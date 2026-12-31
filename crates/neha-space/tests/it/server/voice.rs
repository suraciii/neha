//! Voice dictation and read-aloud endpoints through the real HTTP server and
//! scripted STT, TTS, and chat Providers.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, State as AxumState};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt as _, StreamExt as _};
use neha::model::SpeechRole;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    AccountCreditSummary, BotCreate, ModelDeclaration, ModelOverrides, ProviderAdd, ProviderEdit,
    ProviderProtocol, SpaceQuotaDefaultSet,
};
use neha::usage::{ModelPricing, PricingStatus, ProviderScope, RealtimePricing, UsageCallKind};
use neha_net::proxy::ProxyConfig;
use neha_record::billing::UsageRecordRow;
use neha_record::state::{ModelView, ProviderView};
use neha_record_sql::store::AppendRequest;
use neha_space::config::{DatabasePlan, WorkerPlan};
use neha_space::seam::{
    BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime,
    DeploymentUsageDebit,
};
use neha_space::server::test_support::{TestSessionAuthority, TestSpaceDirectory};
use neha_space::server::{DelegatedSpaceOptions, SpaceOptions};
use neha_space::{DeploymentMode, DeploymentPolicy};
use neha_space_api::voice::{VoiceDictateClientFrame, VoiceDictateServerFrame};
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message as ClientMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Request as ClientRequest;

use super::*;

// ---------------------------------------------------------------------------
// Scripted speech-to-text and chat Providers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RecordedStt {
    authorization: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
}

/// One named multipart form field, decoded for assertions.
fn multipart_field(body: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    let marker = format!("name=\"{name}\"\r\n\r\n");
    let start = text.find(&marker)? + marker.len();
    let rest = &text[start..];
    let end = rest.find("\r\n--").unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

#[derive(Clone)]
enum SttReply {
    Json(Value),
    Status(u16, String),
}

struct Hold {
    arrived: Arc<Notify>,
    release: Arc<Notify>,
}

/// What the fake realtime transcription endpoint does for one session.
#[derive(Clone, Default)]
struct RealtimeScript {
    partial: String,
    final_text: String,
    refuse: bool,
    fail_mid: bool,
    fail_final: bool,
    /// Finalized segments the Provider emits during Recording, before any
    /// client commit (for example a streaming turn that ends early).
    early_finals: Vec<String>,
}

#[derive(Clone)]
struct SttState {
    requests: Arc<std::sync::Mutex<Vec<RecordedStt>>>,
    reply: Arc<std::sync::Mutex<SttReply>>,
    hold: Arc<std::sync::Mutex<Option<Arc<Hold>>>>,
    realtime: Arc<std::sync::Mutex<RealtimeScript>>,
    realtime_hold: Arc<std::sync::Mutex<Option<Arc<Hold>>>>,
    realtime_attempts: Arc<AtomicUsize>,
    realtime_sessions: Arc<AtomicUsize>,
    realtime_appends: Arc<AtomicUsize>,
    realtime_audio_bytes: Arc<AtomicUsize>,
    realtime_commits: Arc<AtomicUsize>,
    realtime_closed: Arc<AtomicUsize>,
    realtime_attempted: Arc<Notify>,
}

struct FakeStt {
    base_url: String,
    requests: Arc<std::sync::Mutex<Vec<RecordedStt>>>,
    reply: Arc<std::sync::Mutex<SttReply>>,
    hold: Arc<std::sync::Mutex<Option<Arc<Hold>>>>,
    realtime: Arc<std::sync::Mutex<RealtimeScript>>,
    realtime_hold: Arc<std::sync::Mutex<Option<Arc<Hold>>>>,
    realtime_attempts: Arc<AtomicUsize>,
    realtime_sessions: Arc<AtomicUsize>,
    realtime_appends: Arc<AtomicUsize>,
    realtime_audio_bytes: Arc<AtomicUsize>,
    realtime_commits: Arc<AtomicUsize>,
    realtime_attempted: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeStt {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeStt {
    async fn start(reply: SttReply) -> Self {
        let state = SttState {
            requests: Arc::new(std::sync::Mutex::new(Vec::new())),
            reply: Arc::new(std::sync::Mutex::new(reply)),
            hold: Arc::new(std::sync::Mutex::new(None)),
            realtime: Arc::new(std::sync::Mutex::new(RealtimeScript::default())),
            realtime_hold: Arc::new(std::sync::Mutex::new(None)),
            realtime_attempts: Arc::new(AtomicUsize::new(0)),
            realtime_sessions: Arc::new(AtomicUsize::new(0)),
            realtime_appends: Arc::new(AtomicUsize::new(0)),
            realtime_audio_bytes: Arc::new(AtomicUsize::new(0)),
            realtime_commits: Arc::new(AtomicUsize::new(0)),
            realtime_closed: Arc::new(AtomicUsize::new(0)),
            realtime_attempted: Arc::new(Notify::new()),
        };
        let app = Router::new()
            .route("/v1/audio/transcriptions", post(stt_handler))
            .route("/v1/realtime", get(realtime_handler))
            .route("/v1/listen", get(deepgram_nova_handler))
            .route("/v2/listen", get(deepgram_flux_handler))
            .layer(DefaultBodyLimit::max(25 * 1024 * 1024))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://{addr}/v1"),
            requests: state.requests,
            reply: state.reply,
            hold: state.hold,
            realtime: state.realtime,
            realtime_hold: state.realtime_hold,
            realtime_attempts: state.realtime_attempts,
            realtime_sessions: state.realtime_sessions,
            realtime_appends: state.realtime_appends,
            realtime_audio_bytes: state.realtime_audio_bytes,
            realtime_commits: state.realtime_commits,
            realtime_attempted: state.realtime_attempted,
            task,
        }
    }

    fn set_reply(&self, reply: SttReply) {
        *self.reply.lock().unwrap() = reply;
    }

    fn hold_next(&self) -> (Arc<Notify>, Arc<Notify>) {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.hold.lock().unwrap() = Some(Arc::new(Hold {
            arrived: Arc::clone(&arrived),
            release: Arc::clone(&release),
        }));
        (arrived, release)
    }

    fn requests(&self) -> Vec<RecordedStt> {
        self.requests.lock().unwrap().clone()
    }

    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn set_realtime(&self, partial: &str, final_text: &str) {
        let mut script = self.realtime.lock().unwrap();
        script.partial = partial.to_owned();
        script.final_text = final_text.to_owned();
        script.refuse = false;
        script.fail_mid = false;
        script.fail_final = false;
        script.early_finals.clear();
    }

    fn set_realtime_early_finals(&self, finals: &[&str]) {
        self.realtime.lock().unwrap().early_finals =
            finals.iter().map(|text| (*text).to_owned()).collect();
    }

    fn refuse_realtime(&self) {
        self.realtime.lock().unwrap().refuse = true;
    }

    fn hold_realtime(&self) -> (Arc<Notify>, Arc<Notify>) {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.realtime_hold.lock().unwrap() = Some(Arc::new(Hold {
            arrived: Arc::clone(&arrived),
            release: Arc::clone(&release),
        }));
        (arrived, release)
    }

    fn fail_realtime_mid(&self) {
        self.realtime.lock().unwrap().fail_mid = true;
    }

    fn fail_realtime_final(&self) {
        self.realtime.lock().unwrap().fail_final = true;
    }

    fn realtime_attempts(&self) -> usize {
        self.realtime_attempts.load(Ordering::SeqCst)
    }

    fn realtime_sessions(&self) -> usize {
        self.realtime_sessions.load(Ordering::SeqCst)
    }

    fn realtime_appends(&self) -> usize {
        self.realtime_appends.load(Ordering::SeqCst)
    }

    fn realtime_commits(&self) -> usize {
        self.realtime_commits.load(Ordering::SeqCst)
    }

    fn realtime_audio_bytes(&self) -> usize {
        self.realtime_audio_bytes.load(Ordering::SeqCst)
    }

    async fn wait_realtime_attempt(&self) {
        self.realtime_attempted.notified().await;
    }
}

async fn stt_handler(
    AxumState(state): AxumState<SttState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    state.requests.lock().unwrap().push(RecordedStt {
        authorization: headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        content_type: headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body: body.to_vec(),
    });
    let hold = state.hold.lock().unwrap().take();
    if let Some(hold) = hold {
        hold.arrived.notify_one();
        hold.release.notified().await;
    }
    let reply = state.reply.lock().unwrap().clone();
    match reply {
        SttReply::Json(value) => (StatusCode::OK, axum::Json(value)).into_response(),
        SttReply::Status(status, body) => {
            (StatusCode::from_u16(status).unwrap(), body).into_response()
        }
    }
}

async fn realtime_handler(AxumState(state): AxumState<SttState>, ws: WebSocketUpgrade) -> Response {
    state.realtime_attempts.fetch_add(1, Ordering::SeqCst);
    state.realtime_attempted.notify_one();
    if state.realtime.lock().unwrap().refuse {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let hold = state.realtime_hold.lock().unwrap().take();
    if let Some(hold) = hold {
        hold.arrived.notify_one();
        hold.release.notified().await;
    }
    state.realtime_sessions.fetch_add(1, Ordering::SeqCst);
    ws.on_upgrade(move |socket| realtime_session(socket, state))
}

/// One OpenAI Realtime Transcription session: the first append earns a
/// partial, every commit a final transcript.
async fn realtime_session(mut socket: WebSocket, state: SttState) {
    let mut appended = false;
    while let Some(Ok(WsMessage::Text(text))) = socket.recv().await {
        let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
            continue;
        };
        let script = state.realtime.lock().unwrap().clone();
        match frame["type"].as_str().unwrap_or_default() {
            "transcription_session.update" | "session.update" => {
                let _ = socket
                    .send(WsMessage::Text(
                        json!({ "type": "session.updated" }).to_string().into(),
                    ))
                    .await;
            }
            "input_audio_buffer.append" => {
                state.realtime_appends.fetch_add(1, Ordering::SeqCst);
                if let Some(audio) = frame["audio"]
                    .as_str()
                    .and_then(|audio| STANDARD.decode(audio).ok())
                {
                    state
                        .realtime_audio_bytes
                        .fetch_add(audio.len(), Ordering::SeqCst);
                }
                if !appended {
                    appended = true;
                    let _ = socket
                        .send(WsMessage::Text(
                            json!({
                                "type": "conversation.item.input_audio_transcription.delta",
                                "delta": script.partial,
                            })
                            .to_string()
                            .into(),
                        ))
                        .await;
                    if script.fail_mid {
                        let _ = socket
                            .send(WsMessage::Text(
                                json!({
                                    "type": "error",
                                    "error": {"message": "the Provider failed mid-utterance"},
                                })
                                .to_string()
                                .into(),
                            ))
                            .await;
                        break;
                    }
                    for segment in &script.early_finals {
                        let _ = socket
                            .send(WsMessage::Text(
                                json!({
                                    "type": "conversation.item.input_audio_transcription.completed",
                                    "transcript": segment,
                                })
                                .to_string()
                                .into(),
                            ))
                            .await;
                    }
                }
            }
            "input_audio_buffer.commit" => {
                state.realtime_commits.fetch_add(1, Ordering::SeqCst);
                if script.fail_final {
                    let _ = socket
                        .send(WsMessage::Text(
                            json!({
                                "type": "error",
                                "error": {"message": "the Provider failed the final transcript"},
                            })
                            .to_string()
                            .into(),
                        ))
                        .await;
                    break;
                }
                let _ = socket
                    .send(WsMessage::Text(
                        json!({
                            "type": "conversation.item.input_audio_transcription.completed",
                            "transcript": script.final_text,
                        })
                        .to_string()
                        .into(),
                    ))
                    .await;
            }
            _ => {}
        }
    }
    state.realtime_closed.fetch_add(1, Ordering::SeqCst);
}

async fn deepgram_nova_handler(
    AxumState(state): AxumState<SttState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    assert_eq!(
        headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Token sk-voice-test")
    );
    if state.realtime.lock().unwrap().refuse {
        return (StatusCode::SERVICE_UNAVAILABLE, "refused").into_response();
    }
    ws.on_upgrade(move |socket| deepgram_nova_session(socket, state))
}

async fn deepgram_nova_session(mut socket: WebSocket, state: SttState) {
    let mut audio = false;
    while let Some(Ok(message)) = socket.recv().await {
        match message {
            WsMessage::Binary(bytes) if !bytes.is_empty() => {
                if !audio && state.realtime.lock().unwrap().fail_mid {
                    let _ = socket
                        .send(WsMessage::Text(
                            json!({
                                "type": "Error",
                                "description": "the Provider failed mid-dictation",
                            })
                            .to_string()
                            .into(),
                        ))
                        .await;
                    let _ = socket.close().await;
                    break;
                }
                audio = true;
            }
            WsMessage::Text(text) => {
                let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                match frame["type"].as_str() {
                    Some("Finalize") => {
                        let transcript = if audio {
                            "deepgram nova transcript"
                        } else {
                            ""
                        };
                        let _ = socket
                            .send(WsMessage::Text(
                                json!({
                                    "type": "Results",
                                    "channel": {"alternatives": [{"transcript": transcript}]},
                                    "is_final": true,
                                    "speech_final": true,
                                    "from_finalize": true,
                                })
                                .to_string()
                                .into(),
                            ))
                            .await;
                    }
                    Some("CloseStream") => break,
                    _ => {}
                }
            }
            WsMessage::Close(_) => break,
            _ => {}
        }
    }
}

async fn deepgram_flux_handler(
    AxumState(state): AxumState<SttState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    assert_eq!(
        headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Token sk-voice-test")
    );
    ws.on_upgrade(move |socket| deepgram_flux_session(socket, state))
}

async fn deepgram_flux_session(mut socket: WebSocket, state: SttState) {
    let _ = socket
        .send(WsMessage::Text(
            json!({"type": "Connected"}).to_string().into(),
        ))
        .await;
    let mut audio = false;
    while let Some(Ok(message)) = socket.recv().await {
        match message {
            WsMessage::Binary(bytes) if !bytes.is_empty() => {
                if !audio {
                    audio = true;
                    let script = state.realtime.lock().unwrap().clone();
                    for (turn_index, segment) in script.early_finals.iter().enumerate() {
                        let _ = socket
                            .send(WsMessage::Text(
                                json!({
                                    "type": "TurnInfo",
                                    "event": "EndOfTurn",
                                    "transcript": segment,
                                    "turn_index": turn_index,
                                    "trigger": "eager",
                                })
                                .to_string()
                                .into(),
                            ))
                            .await;
                    }
                    if script.fail_mid {
                        let _ = socket
                            .send(WsMessage::Text(
                                json!({
                                    "type": "Error",
                                    "description": "the Provider failed mid-dictation",
                                })
                                .to_string()
                                .into(),
                            ))
                            .await;
                        let _ = socket.close().await;
                        break;
                    }
                }
            }
            WsMessage::Text(text) => {
                let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                match frame["type"].as_str() {
                    Some("ForceEndTurn") => {
                        let script = state.realtime.lock().unwrap().clone();
                        if script.fail_final {
                            let _ = socket
                                .send(WsMessage::Text(
                                    json!({
                                        "type": "Error",
                                        "description": "FORCE_END_TURN_NO_ACTIVE_TURN",
                                    })
                                    .to_string()
                                    .into(),
                                ))
                                .await;
                            break;
                        }
                        let transcript = if !script.final_text.is_empty() {
                            script.final_text.clone()
                        } else if audio {
                            "deepgram flux transcript".to_owned()
                        } else {
                            String::new()
                        };
                        let _ = socket
                            .send(WsMessage::Text(
                                json!({
                                    "type": "TurnInfo",
                                    "event": "EndOfTurn",
                                    "transcript": transcript,
                                    "turn_index": 0,
                                    "trigger": "manual",
                                })
                                .to_string()
                                .into(),
                            ))
                            .await;
                    }
                    Some("CloseStream") => break,
                    _ => {}
                }
            }
            WsMessage::Close(_) => break,
            _ => {}
        }
    }
}

#[derive(Clone)]
enum ChatReply {
    Sse(String),
    Status(u16),
}

#[derive(Clone)]
struct ChatState {
    requests: Arc<std::sync::Mutex<Vec<Value>>>,
    reply: Arc<std::sync::Mutex<ChatReply>>,
}

struct FakeChat {
    base_url: String,
    requests: Arc<std::sync::Mutex<Vec<Value>>>,
    reply: Arc<std::sync::Mutex<ChatReply>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeChat {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeChat {
    async fn start(reply: ChatReply) -> Self {
        let state = ChatState {
            requests: Arc::new(std::sync::Mutex::new(Vec::new())),
            reply: Arc::new(std::sync::Mutex::new(reply)),
        };
        let app = Router::new()
            .route("/v1/chat/completions", post(chat_handler))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://{addr}/v1"),
            requests: state.requests,
            reply: state.reply,
            task,
        }
    }

    fn set_reply(&self, reply: ChatReply) {
        *self.reply.lock().unwrap() = reply;
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

async fn chat_handler(
    AxumState(state): AxumState<ChatState>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    state.requests.lock().unwrap().push(body);
    match state.reply.lock().unwrap().clone() {
        ChatReply::Sse(text) => {
            let stream = format!(
                "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                json!({"choices": [{"delta": {"content": text}}]}),
                json!({"choices": [], "usage": {"prompt_tokens": 1000, "completion_tokens": 10}}),
            );
            Response::builder()
                .header(CONTENT_TYPE, "text/event-stream")
                .body(Body::from(stream))
                .unwrap()
        }
        ChatReply::Status(status) => {
            (StatusCode::from_u16(status).unwrap(), "upstream failed").into_response()
        }
    }
}

// ---------------------------------------------------------------------------
// Provider and HTTP helpers
// ---------------------------------------------------------------------------

fn priced(input: u64, output: u64, audio_input_per_minute: Option<u64>) -> ModelPricing {
    ModelPricing {
        input,
        output,
        audio_input_per_minute,
        ..ModelPricing::free()
    }
}

fn declaration(
    name: &str,
    tools: bool,
    pricing: Option<ModelPricing>,
    enabled: Option<bool>,
) -> ModelDeclaration {
    ModelDeclaration {
        name: name.to_owned(),
        overrides: ModelOverrides {
            context_limit: Some(16_000),
            max_output: Some(2_000),
            reads_images: Some(false),
            // Speech Models default tools off; only conversation Models carry
            // the requested tools capability in these fixtures.
            tools: neha::model::speech_role_for_name(name)
                .is_none()
                .then_some(tools),
            thinking: None,
            pricing,
            speech: None,
            enabled,
        },
    }
}

fn provider_add(
    name: &str,
    base_url: &str,
    declarations: Vec<ModelDeclaration>,
    default_model: Option<&str>,
    personal: bool,
) -> CommandCall {
    CommandCall::ProviderAdd(ProviderAdd {
        name: Some(name.to_owned()),
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        declarations,
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url: base_url.to_owned(),
        api_key: "sk-voice-test".to_owned(),
        default_model: default_model.map(str::to_owned),
        thinking: None,
        vendor: None,
        discover: false,
        personal,
    })
}

async fn add_provider(socket: &mut Socket, command_call: CommandCall) -> (Id, Vec<Id>) {
    let added = command(socket, Id::new(), command_call).await;
    let provider = serde_json::from_value(added["provider"].clone()).unwrap();
    let models = added["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| serde_json::from_value(model["id"].clone()).unwrap())
        .collect();
    (provider, models)
}

async fn add_chat_default(socket: &mut Socket, base_url: &str) -> Id {
    let (_, models) = add_provider(
        socket,
        provider_add(
            "Chat",
            base_url,
            vec![declaration(
                "chat-model",
                true,
                Some(priced(0, 0, None)),
                None,
            )],
            Some("chat-model"),
            false,
        ),
    )
    .await;
    models[0]
}

async fn add_stt_space(
    socket: &mut Socket,
    name: &str,
    base_url: &str,
    model: &str,
    pricing: Option<ModelPricing>,
) -> (Id, Id) {
    let (provider, models) = add_provider(
        socket,
        provider_add(
            name,
            base_url,
            vec![declaration(model, false, pricing, None)],
            None,
            false,
        ),
    )
    .await;
    (provider, models[0])
}

async fn add_stt_personal(
    socket: &mut Socket,
    name: &str,
    base_url: &str,
    model: &str,
    pricing: Option<ModelPricing>,
) -> (Id, Id) {
    let (provider, models) = add_provider(
        socket,
        provider_add(
            name,
            base_url,
            vec![declaration(model, false, pricing, None)],
            None,
            true,
        ),
    )
    .await;
    (provider, models[0])
}

async fn send_voice(
    endpoint: &str,
    token: Option<&str>,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> reqwest::Response {
    let mut request = http_client().post(endpoint);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(content_type) = content_type {
        request = request.header(reqwest::header::CONTENT_TYPE, content_type);
    }
    request.body(body).send().await.unwrap()
}

async fn post_voice(
    running: &Running,
    token: Option<&str>,
    query: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> reqwest::Response {
    let endpoint = format!("{}/api/voice/transcribe{query}", running.url());
    send_voice(&endpoint, token, content_type, body).await
}

async fn voice_config(running: &Running, token: &str) -> Value {
    let response = http_client()
        .get(format!("{}/api/voice/config", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    response.json().await.unwrap()
}

async fn ledger_rows(running: &Running, account: Id) -> Vec<UsageRecordRow> {
    running
        .test_fields()
        .store
        .usage_records(Some(account), None, false)
        .await
        .unwrap()
}

async fn owner_setup() -> (tempfile::TempDir, Running, Socket, String, Id) {
    let (directory, running, invite) = running().await;
    let (socket, token) = admin(&running, &invite).await;
    let owner = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account
        .id;
    (directory, running, socket, token, owner)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn voice_endpoints_require_authentication() {
    let (_directory, running, _invite) = running().await;
    let response = post_voice(&running, None, "", Some("audio/webm"), b"audio".to_vec()).await;
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], json!("unauthorized"));

    let config = http_client()
        .get(format!("{}/api/voice/config", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(config.status(), reqwest::StatusCode::UNAUTHORIZED);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn transcription_passes_audio_through_and_records_the_ledger() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Json(json!({
        "text": "  hello voice  ",
        "usage": {"input_tokens": 100_000, "output_tokens": 50_000}
    })))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    let (provider_id, _) = add_stt_space(
        &mut socket,
        "Space Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(1_000_000, 2_000_000, None)),
    )
    .await;

    // More than the Space's global 64 KiB body limit: the route's own 25 MiB
    // allowance must apply.
    let audio: Vec<u8> = (0..80 * 1024).map(|index| (index % 251) as u8).collect();
    let response = post_voice(
        &running,
        Some(&token),
        "?duration_ms=4000",
        Some("audio/webm;codecs=opus"),
        audio.clone(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body,
        json!({"raw_text": "hello voice", "text": "hello voice"})
    );

    let requests = stt.requests();
    assert_eq!(requests.len(), 1);
    let sent = &requests[0];
    assert_eq!(sent.authorization.as_deref(), Some("Bearer sk-voice-test"));
    assert!(
        sent.content_type
            .as_deref()
            .is_some_and(|value| value.starts_with("multipart/form-data; boundary=")),
        "unexpected content type: {:?}",
        sent.content_type
    );
    let multipart = String::from_utf8_lossy(&sent.body);
    assert!(multipart.contains("name=\"model\""), "{multipart}");
    assert!(multipart.contains("\r\n\r\nwhisper-1\r\n"), "{multipart}");
    assert!(
        multipart.contains("name=\"file\"; filename=\"audio.webm\""),
        "{multipart}"
    );
    assert!(
        multipart.contains("Content-Type: audio/webm"),
        "{multipart}"
    );
    assert!(
        sent.body.windows(audio.len()).any(|window| window == audio),
        "the original audio bytes must reach the Provider unchanged"
    );

    let rows = ledger_rows(&running, owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(transcribe.len(), 1, "{rows:?}");
    let row = transcribe[0];
    assert_eq!(row.acting_user_id, owner);
    assert_eq!(row.provider_scope, ProviderScope::Space);
    assert_eq!(row.provider_id, provider_id);
    assert_eq!(row.model_name, "whisper-1");
    assert_eq!(row.usage.uncached_input, 100_000);
    assert_eq!(row.usage.output, 50_000);
    assert_eq!(row.cost_micro_usd, 200_000);
    assert_eq!(row.pricing_status, PricingStatus::Priced);
    assert_eq!(row.bot_id, None);
    assert_eq!(row.run_id, None);
    assert!(row.idempotency_key.starts_with("assist:transcribe:"));
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn audio_reservation_blocks_a_second_member_while_a_low_hint_call_is_in_flight() {
    let stt = FakeStt::start(SttReply::Json(json!({"text": "hosted words"}))).await;
    let catalog_provider_id = Id::new();
    let catalog_model_id = Id::new();
    let provider: ProviderView = serde_json::from_value(json!({
        "id": catalog_provider_id,
        "protocol": "chat_completions",
        "base_url": "https://hosted.invalid/v1",
        "name": "Hosted Voice",
        "enabled": true,
        "scope": "deployment",
    }))
    .unwrap();
    let model: ModelView = serde_json::from_value(json!({
        "id": catalog_model_id,
        "provider": catalog_provider_id,
        "name": "whisper-1",
        "context_limit": 16000,
        "max_output": 2000,
        "reads_images": false,
        "thinks": false,
        "tools": false,
        "speech": "transcribe",
        "scope": "deployment",
        "pricing": {"input": 0, "output": 0, "audio_input_per_minute": 6000},
        "is_default": false,
        "display_name": "Whisper"
    }))
    .unwrap();
    let runtime_provider: ProviderView = serde_json::from_value(json!({
        "id": catalog_provider_id,
        "protocol": "chat_completions",
        "base_url": stt.base_url,
        "name": "Hosted Voice",
        "enabled": true,
        "scope": "deployment",
    }))
    .unwrap();
    let runtime_model: ModelView = serde_json::from_value(json!({
        "id": catalog_model_id,
        "provider": catalog_provider_id,
        "name": "whisper-1",
        "context_limit": 16000,
        "max_output": 2000,
        "reads_images": false,
        "thinks": false,
        "tools": false,
        "speech": "transcribe",
        "scope": "deployment",
        "pricing": {"input": 0, "output": 0, "audio_input_per_minute": 6000},
        "is_default": false,
        "display_name": "Whisper"
    }))
    .unwrap();
    let tts_model_id = Id::new();
    let tts_model: ModelView = serde_json::from_value(json!({
        "id": tts_model_id,
        "provider": catalog_provider_id,
        "name": "tts-1",
        "context_limit": 16000,
        "max_output": 2000,
        "reads_images": false,
        "thinks": false,
        "tools": false,
        "speech": "synthesize",
        "scope": "deployment",
        "pricing": {"input": 0, "output": 0, "tts_per_million_chars": 15_000_000},
        "is_default": false,
        "display_name": "TTS"
    }))
    .unwrap();
    let stub = Arc::new(FakeDelegated {
        catalog: DeploymentModelCatalog {
            providers: vec![provider],
            models: vec![model, tts_model],
            default_model_id: None,
            funded: true,
            ever_funded: true,

            web_search: Default::default(),
        },
        runtime: DeploymentModelRuntime {
            provider: runtime_provider,
            model: runtime_model,
            api_key: "sk-hosted-voice".to_owned(),
        },
        // $0.01 remains: below the full-hour audio reservation ($0.36), so a
        // second in-flight call must be refused even with a 1s client hint.
        credit: std::sync::Mutex::new(Some(credit_summary(1_000_000, 990_000, false, false))),
        debits: std::sync::Mutex::new(Vec::new()),
    });

    let directory = tempfile::tempdir().unwrap();
    let space_id = Id::new();
    let policy =
        DeploymentPolicy::resolve(DeploymentMode::Local, false, None, false, false, Some(1))
            .unwrap();
    let mut options = SpaceOptions::from_env_for_test(test_home(directory.path())).unwrap();
    options.public_url = None;
    options.workers = WorkerPlan::LocalOnly;
    options.proxy = ProxyConfig::local_for_test();
    options.database_plan = Some(DatabasePlan::Sqlite);
    let delegated: Arc<dyn DelegatedModels> = stub.clone();
    options.delegated = Some(DelegatedSpaceOptions {
        authority: Arc::new(TestSessionAuthority),
        directory: Arc::new(TestSpaceDirectory),
        space_id: Some(space_id.to_string()),
        policy,
        cluster_node: None,
        database: None,
        space_id_override: None,
        storage: None,
        shared: None,
        models: Some(delegated),
        deployment_plugins: None,
        deployment_flags: None,
        hosted_compute: None,
    });
    let running = neha_space::test_support::server::start_with_options_for_test(options, 0)
        .await
        .unwrap();
    let (mut socket, token) = admin(&running, "").await;
    let owner = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account
        .id;
    let (_member, member_token) = add_joined_member(&running, "Member").await;

    let (arrived, release) = stt.hold_next();
    let endpoint = format!("{}/api/voice/transcribe?duration_ms=1000", running.url());
    let first_token = token.clone();
    let first = tokio::spawn(async move {
        send_voice(
            &endpoint,
            Some(&first_token),
            Some("audio/webm"),
            b"low-hint".to_vec(),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the first request reaches the Provider");

    // Same Account calling another Deployment voice endpoint (independent lock)
    // is refused by the full-hour audio reservation ($0.36 > $0.01 remaining),
    // proving the 1s client hint never weakens the Account's reservation.
    let (owner_speech_status, owner_speech_code, _) =
        speech_refusal(&running, &token, json!({"text": "hello"})).await;
    assert_eq!(owner_speech_status, reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(owner_speech_code, "quota");
    assert_eq!(
        stt.request_count(),
        1,
        "the same Account's concurrent call is refused before it reaches the Provider"
    );

    // Another Member in the same Space has an independent Account credit pool
    // and is NOT blocked by the first Member's in-flight reservation.
    let second = post_voice(
        &running,
        Some(&member_token),
        "?duration_ms=1000",
        Some("audio/webm"),
        b"second-audio".to_vec(),
    )
    .await;
    assert_eq!(second.status(), reqwest::StatusCode::OK);
    assert_eq!(stt.request_count(), 2);

    // The Provider reports 6 seconds; the 1s hint never overrides it.
    stt.set_reply(SttReply::Json(json!({
        "text": "hosted words",
        "usage": {"type": "duration", "seconds": 6}
    })));
    release.notify_one();
    let response = first.await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let rows = ledger_rows(&running, owner).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].call_kind, UsageCallKind::Transcribe);
    assert_eq!(rows[0].cost_micro_usd, 600);
    assert_eq!(rows[0].pricing_status, PricingStatus::Priced);
    assert!(rows[0].deployment_synced);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn duration_usage_and_reported_duration_bill_audio_minutes() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Json(json!({
        "text": "spoken words",
        "usage": {"type": "duration", "seconds": 6}
    })))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_stt_space(
        &mut socket,
        "Space Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(6_000))),
    )
    .await;

    let response = post_voice(
        &running,
        Some(&token),
        "?duration_ms=1000",
        Some("audio/ogg"),
        b"ogg-audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    // The Provider's reported duration wins over the client's hint.
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["raw_text"], json!("spoken words"));

    let rows = ledger_rows(&running, owner).await;
    let duration_row = rows
        .iter()
        .find(|row| row.call_kind == UsageCallKind::Transcribe)
        .expect("duration transcription ledger row");
    assert_eq!(duration_row.usage.uncached_input, 0);
    assert_eq!(duration_row.cost_micro_usd, 600);
    assert_eq!(duration_row.pricing_status, PricingStatus::Priced);

    // Without a Provider-reported duration the bounded client hint bills;
    // the in-flight reservation still reserved a full hour of audio.
    stt.set_reply(SttReply::Json(json!({"text": "second"})));
    let response = post_voice(
        &running,
        Some(&token),
        "?duration_ms=60000",
        Some("audio/wav"),
        b"wav-audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let rows = ledger_rows(&running, owner).await;
    let unreported = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .find(|row| row.model_name == "whisper-1" && row.cost_micro_usd == 6_000)
        .expect("unreported duration transcription ledger row");
    assert_eq!(unreported.pricing_status, PricingStatus::Priced);

    let response = post_voice(
        &running,
        Some(&token),
        "?duration_ms=999999999",
        Some("audio/aac"),
        b"aac-audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let rows = ledger_rows(&running, owner).await;
    assert!(
        rows.iter().any(|row| {
            row.call_kind == UsageCallKind::Transcribe && row.cost_micro_usd == 360_000
        }),
        "a client duration hint is clamped to one hour: {rows:?}"
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row.call_kind == UsageCallKind::Transcribe)
            .count(),
        3,
        "each Provider attempt still writes its ledger row"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn polish_tidies_text_with_names_and_falls_back_to_raw() {
    let (_directory, running, mut socket, token, _owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Json(json!({
        "text": "tidy text",
        "usage": {"input_tokens": 10, "output_tokens": 5}
    })))
    .await;
    let chat = FakeChat::start(ChatReply::Sse("Tidied text.".to_owned())).await;
    add_chat_default(&mut socket, &chat.base_url).await;
    add_stt_space(
        &mut socket,
        "Space Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(1_000_000, 1_000_000, None)),
    )
    .await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            name: "Research Bot".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
            description: None,
        }),
    )
    .await;
    let chat_id: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();

    let response = post_voice(
        &running,
        Some(&token),
        &format!("?polish=true&chat={chat_id}"),
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body,
        json!({"raw_text": "tidy text", "text": "Tidied text."})
    );

    let chat_requests = chat.requests();
    assert_eq!(chat_requests.len(), 1);
    let messages = chat_requests[0]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[1]["role"], "user");
    let user = messages[1]["content"].as_str().unwrap();
    assert!(
        user.starts_with("Names: Research Bot"),
        "the viewed Chat's Bot name is listed first: {user}"
    );
    assert!(user.contains("Transcript: tidy text"), "{user}");
    assert_eq!(chat_requests[0]["max_tokens"].as_u64(), Some(128));

    // A failed polish degrades to the raw transcript and still succeeds.
    chat.set_reply(ChatReply::Status(500));
    stt.set_reply(SttReply::Json(json!({"text": "second raw"})));
    let response = post_voice(
        &running,
        Some(&token),
        "?polish=true",
        Some("audio/webm"),
        b"audio-2".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body,
        json!({"raw_text": "second raw", "text": "second raw"})
    );
    assert!(
        chat.requests().len() >= 2,
        "the failed polish still attempted the chat Provider"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dictation_hotwords_follow_recent_chat_context_and_polish() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Json(json!({
        "text": "tidy text",
        "usage": {"input_tokens": 10, "output_tokens": 5}
    })))
    .await;
    let chat = FakeChat::start(ChatReply::Sse("Tidied text.".to_owned())).await;
    add_chat_default(&mut socket, &chat.base_url).await;
    add_stt_space(
        &mut socket,
        "Space Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(1_000_000, 1_000_000, None)),
    )
    .await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            name: "Research Bot".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
            description: None,
        }),
    )
    .await;
    let chat_id: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let bot_id: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();
    let empty_bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            name: "Fresh Bot".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
            description: None,
        }),
    )
    .await;
    let empty_chat: Id = serde_json::from_value(empty_bot["chat"]["id"].clone()).unwrap();
    let history = [
        (
            Author::User(owner),
            "Old history mentions legacyterm and excluded.toml.",
        ),
        (Author::User(owner), "Recent alpha uses beta.v2."),
        (
            Author::Bot(bot_id),
            "Recent beta uses gamma-service and 12345.",
        ),
        (Author::User(owner), "Use “Bluebird” for the code name."),
        (
            Author::User(owner),
            "Sensitive sk-live-SECRET123 and password=hunter2 must not leak.",
        ),
        (
            Author::User(owner),
            "The second recent turn mentions Project_Aurora.",
        ),
        (
            Author::User(owner),
            "Please deploy “Project Aurora” with voice.toml and config_alpha for Research Bot.",
        ),
    ];
    let drafts = history
        .into_iter()
        .map(|(author, text)| {
            let is_bot = matches!(author, Author::Bot(_));
            let draft = EventDraft::new(
                EventKind::MessageAdded,
                author,
                json!({
                    "message": Id::new(),
                    "chat": chat_id,
                    "text": text,
                    "run": null,
                }),
            );
            if is_bot { draft.acting(owner) } else { draft }
        })
        .collect();
    running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "voice-hotword-context",
            drafts,
        ))
        .await
        .unwrap();

    let response = post_voice(
        &running,
        Some(&token),
        &format!("?polish=true&chat={chat_id}"),
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body,
        json!({"raw_text": "tidy text", "text": "Tidied text."})
    );

    let stt_requests = stt.requests();
    assert_eq!(stt_requests.len(), 1);
    let prompt = multipart_field(&stt_requests[0].body, "prompt").expect("prompt field");
    assert!(prompt.starts_with("Terms: "), "{prompt}");
    for expected in [
        "Project Aurora",
        "voice.toml",
        "config_alpha",
        "Research Bot",
        "Bluebird",
        "beta.v2",
        "gamma-service",
        "Project_Aurora",
    ] {
        assert!(
            prompt.contains(expected),
            "prompt missing {expected}: {prompt}"
        );
    }
    for forbidden in [
        "legacyterm",
        "excluded.toml",
        "sk-live-SECRET123",
        "hunter2",
        "12345",
    ] {
        assert!(
            !prompt.contains(forbidden),
            "prompt leaked {forbidden}: {prompt}"
        );
    }
    assert!(
        prompt.chars().count() <= 200,
        "the prompt respects the character bound: {prompt}"
    );
    assert!(
        !prompt.contains("Fresh Bot"),
        "a visible but unmentioned Bot name is not appended: {prompt}"
    );
    let terms = prompt.strip_prefix("Terms: ").unwrap();
    assert!(
        terms.split(", ").count() <= 30,
        "at most thirty terms: {prompt}"
    );

    let chat_requests = chat.requests();
    assert_eq!(chat_requests.len(), 1);
    let messages = chat_requests[0]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "system");
    let user = messages[1]["content"].as_str().unwrap();
    assert!(
        user.starts_with("Names: Research Bot"),
        "the viewed Chat's Bot name is still listed first: {user}"
    );
    let context_terms = user
        .lines()
        .find(|line| line.starts_with("Context terms: "))
        .expect("the polish prompt carries Context terms");
    assert!(
        context_terms.chars().count() <= 200,
        "the Context terms line respects the conservative character bound: {context_terms}"
    );
    assert!(
        !context_terms.contains("Fresh Bot"),
        "the polish Context terms line does not append unmentioned Bot names: {context_terms}"
    );
    for expected in [
        "Project Aurora",
        "voice.toml",
        "config_alpha",
        "Research Bot",
    ] {
        assert!(
            context_terms.contains(expected),
            "Context terms missing {expected}: {context_terms}"
        );
    }
    for forbidden in [
        "legacyterm",
        "excluded.toml",
        "sk-live-SECRET123",
        "hunter2",
    ] {
        assert!(
            !context_terms.contains(forbidden),
            "Context terms leaked {forbidden}: {context_terms}"
        );
    }
    assert!(user.contains("Transcript: tidy text"), "{user}");

    // An empty Chat and an unreadable Chat both degrade to no prompt, and
    // dictation itself still succeeds.
    for query in [
        format!("?chat={empty_chat}&duration_ms=4000"),
        format!("?chat={}&duration_ms=4000", Id::new()),
    ] {
        let response = post_voice(
            &running,
            Some(&token),
            &query,
            Some("audio/webm"),
            b"audio".to_vec(),
        )
        .await;
        assert_eq!(response.status(), reqwest::StatusCode::OK, "{query}");
    }
    let requests = stt.requests();
    assert_eq!(requests.len(), 3);
    assert!(
        multipart_field(&requests[1].body, "prompt").is_none(),
        "an empty Chat sends no prompt"
    );
    assert!(
        multipart_field(&requests[2].body, "prompt").is_none(),
        "an unreadable Chat degrades to no prompt"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn personal_models_stay_private_and_space_quota_refuses_without_a_row() {
    let (_directory, running, mut owner_socket, owner_token, _owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Json(json!({
        "text": "space words",
        "usage": {"input_tokens": 100_000, "output_tokens": 50_000}
    })))
    .await;
    add_chat_default(&mut owner_socket, "http://127.0.0.1:9/v1").await;
    let (space_provider, space_model) = add_stt_space(
        &mut owner_socket,
        "Space Voice",
        &stt.base_url,
        "gpt-4o-transcribe",
        Some(priced(1_000_000, 2_000_000, None)),
    )
    .await;
    let (owner_personal_provider, owner_personal_model) = add_stt_personal(
        &mut owner_socket,
        "Owner Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(1_000_000, 1_000_000, None)),
    )
    .await;

    let (member, member_token) = add_joined_member(&running, "Member").await;
    let mut member_socket = open_socket(&running, &member_token).await;
    let (member_personal_provider, member_personal_models) = add_provider(
        &mut member_socket,
        provider_add(
            "Member Voice",
            &stt.base_url,
            vec![declaration(
                "whisper-large-v3-turbo",
                true,
                Some(priced(1_000_000, 2_000_000, None)),
                None,
            )],
            None,
            true,
        ),
    )
    .await;
    let member_personal_model = member_personal_models[0];

    // The owner sees their own Personal Model and the Space Model, never the
    // Member's Personal Model. The Member sees their own Personal Model and
    // the Space Model, never the owner's Personal Model.
    let owner_config = voice_config(&running, &owner_token).await;
    assert_eq!(owner_config["available"], json!(true));
    let owner_options: Vec<&Value> = owner_config["models"].as_array().unwrap().iter().collect();
    assert_eq!(owner_options.len(), 2, "{owner_config}");
    assert_eq!(
        owner_config["auto"],
        owner_options[0].clone(),
        "auto is the first candidate"
    );
    assert_eq!(owner_options[0]["model_id"], json!(owner_personal_model));
    assert_eq!(owner_options[0]["provider_scope"], json!("personal"));
    assert_eq!(owner_options[1]["model_id"], json!(space_model));
    assert_eq!(owner_options[1]["provider_scope"], json!("space"));
    assert!(
        !owner_config
            .to_string()
            .contains(&member_personal_provider.to_string()),
        "the owner must not see the Member's Personal Provider: {owner_config}"
    );

    let member_config = voice_config(&running, &member_token).await;
    let member_options: Vec<&Value> = member_config["models"].as_array().unwrap().iter().collect();
    assert_eq!(member_options.len(), 2, "{member_config}");
    assert_eq!(
        member_config["auto"], *member_options[0],
        "a Personal Model sorts before the Space Model"
    );
    assert_eq!(member_options[0]["model_id"], json!(member_personal_model));
    assert_eq!(member_options[0]["provider_scope"], json!("personal"));
    assert_eq!(member_options[1]["model_id"], json!(space_model));
    assert_eq!(member_options[1]["provider_scope"], json!("space"));
    assert!(
        !member_config
            .to_string()
            .contains(&owner_personal_provider.to_string()),
        "a Member must not see another User's Personal Provider: {member_config}"
    );
    assert!(
        !member_config
            .to_string()
            .contains(&owner_personal_model.to_string()),
        "a Member must not see another User's Personal Model: {member_config}"
    );

    // Another User's Personal Model cannot be selected, while the Member's own
    // Personal Model succeeds without consuming the Space quota.
    let response = post_voice(
        &running,
        Some(&member_token),
        &format!("?provider={owner_personal_provider}&model={owner_personal_model}"),
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(stt.request_count(), 0);

    let response = post_voice(
        &running,
        Some(&member_token),
        &format!("?provider={member_personal_provider}&model={member_personal_model}"),
        Some("audio/webm"),
        b"audio-personal".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(stt.request_count(), 1);
    let personal_rows = ledger_rows(&running, member).await;
    assert_eq!(personal_rows.len(), 1);
    assert_eq!(personal_rows[0].provider_scope, ProviderScope::Personal);
    assert_eq!(personal_rows[0].provider_id, member_personal_provider);
    assert_eq!(personal_rows[0].model_name, "whisper-large-v3-turbo");
    assert_eq!(personal_rows[0].acting_user_id, member);
    assert_eq!(personal_rows[0].cost_micro_usd, 200_000);

    // A Space Model called by a Member records the Space scope and Member attribution.
    let response = post_voice(
        &running,
        Some(&member_token),
        &format!("?provider={space_provider}&model={space_model}"),
        Some("audio/webm"),
        b"audio-space".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let rows = ledger_rows(&running, member).await;
    let space_row = rows
        .iter()
        .find(|row| row.provider_scope == ProviderScope::Space)
        .expect("member's Space transcription row");
    assert_eq!(space_row.call_kind, UsageCallKind::Transcribe);
    assert_eq!(space_row.acting_user_id, member);
    assert_eq!(space_row.provider_id, space_provider);
    assert_eq!(space_row.model_name, "gpt-4o-transcribe");
    assert_eq!(space_row.cost_micro_usd, 200_000);

    // A zero monthly limit refuses the next Space call with no ledger row and
    // no upstream request. The Personal call above never counted against it.
    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;
    let upstream_before = stt.request_count();
    let response = post_voice(
        &running,
        Some(&member_token),
        &format!("?provider={space_provider}&model={space_model}"),
        Some("audio/webm"),
        b"audio-refused".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    let refusal: Value = response.json().await.unwrap();
    assert_eq!(refusal["code"], json!("quota"), "{refusal}");
    assert_eq!(stt.request_count(), upstream_before);
    assert_eq!(ledger_rows(&running, member).await.len(), 2);

    member_socket.close(None).await.unwrap();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn validation_rejects_empty_bad_types_and_missing_models() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Json(json!({
        "text": "   ",
        "usage": {"input_tokens": 5, "output_tokens": 1}
    })))
    .await;

    // No candidate: an Anthropic-only Provider is not an STT endpoint even
    // when its Model name looks like one.
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: Some("Anthropic".to_owned()),
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            declarations: vec![ModelDeclaration {
                name: "whisper-1".to_owned(),
                overrides: ModelOverrides {
                    tools: Some(true),
                    ..ModelOverrides::default()
                },
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::AnthropicMessages,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "sk-voice-test".to_owned(),
            default_model: Some("whisper-1".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    assert!(added["provider"].is_string());

    let config = voice_config(&running, &token).await;
    // The additive `tts` and `realtime` halves are empty here; the
    // transcription half is as before.
    assert_eq!(
        config,
        json!({
            "available": false,
            "auto": null,
            "models": [],
            "tts": {"available": false, "auto": null, "models": []},
            "realtime": {"available": false, "auto": null, "models": []},
        })
    );
    let response = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let error: Value = response.json().await.unwrap();
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("no speech-to-text Model is connected"),
        "{error}"
    );

    let (provider, model) = add_stt_space(
        &mut socket,
        "Space Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(1_000_000, 1_000_000, None)),
    )
    .await;

    // Empty body.
    let response = post_voice(&running, Some(&token), "", Some("audio/webm"), Vec::new()).await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        response.json::<Value>().await.unwrap()["message"],
        json!("the recording is empty")
    );

    // Unsupported Content-Type.
    for content_type in [Some("application/json"), Some("audio/flac"), None] {
        let response =
            post_voice(&running, Some(&token), "", content_type, b"audio".to_vec()).await;
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
        assert_eq!(
            response.json::<Value>().await.unwrap()["message"],
            json!("this audio format is not supported; use webm, mp4, ogg, wav, mp3, or aac"),
            "{content_type:?}"
        );
    }

    // Partial and unknown overrides.
    let response = post_voice(
        &running,
        Some(&token),
        &format!("?provider={provider}"),
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        response.json::<Value>().await.unwrap()["message"],
        json!("a voice Model override needs both provider and model")
    );

    let response = post_voice(
        &running,
        Some(&token),
        &format!("?provider={}&model={}", Id::new(), model),
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        response.json::<Value>().await.unwrap()["message"],
        json!("the selected voice Model is not available")
    );

    let response = post_voice(
        &running,
        Some(&token),
        "?provider=not-an-id&model=also-bad",
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);

    assert_eq!(stt.request_count(), 0);
    assert!(ledger_rows(&running, owner).await.is_empty());

    // An empty transcript answers with no text, and the Provider attempt is
    // still billed; the composer turns the empty answer into a retry offer.
    let response = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"audio-empty-text".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"raw_text": "", "text": ""})
    );
    assert_eq!(stt.request_count(), 1);
    let rows = ledger_rows(&running, owner).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].call_kind, UsageCallKind::Transcribe);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn request_body_over_25_mib_is_rejected() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Json(json!({"text": "never"}))).await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_stt_space(
        &mut socket,
        "Space Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(1_000_000, 1_000_000, None)),
    )
    .await;

    let too_large = vec![0_u8; 25 * 1024 * 1024 + 1];
    let response = post_voice(&running, Some(&token), "", Some("audio/webm"), too_large).await;
    assert_eq!(response.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], json!("invalid_argument"));
    assert!(
        error["message"].as_str().unwrap().contains("25 MiB"),
        "{error}"
    );
    assert_eq!(stt.request_count(), 0);
    assert!(ledger_rows(&running, owner).await.is_empty());

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn config_orders_speech_to_text_candidates_and_reports_auto() {
    let (_directory, running, mut socket, token, _owner) = owner_setup().await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_provider(
        &mut socket,
        provider_add(
            "Space Voice",
            "http://127.0.0.1:9/v1",
            vec![
                declaration("whisper-1", true, None, None),
                declaration("gpt-4o-transcribe", true, None, None),
                declaration("tts-1", true, None, None),
                declaration("gpt-4o-mini-transcribe", true, None, Some(false)),
                declaration("custom-stt", true, None, None),
            ],
            None,
            false,
        ),
    )
    .await;
    // A disabled Provider never contributes candidates.
    let (disabled_provider, _) = add_provider(
        &mut socket,
        provider_add(
            "Disabled Voice",
            "http://127.0.0.1:9/v1",
            vec![declaration("whisper-large-v3", true, None, None)],
            None,
            false,
        ),
    )
    .await;
    let _ = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderEdit(ProviderEdit {
            provider: disabled_provider,
            name: None,
            enabled: Some(false),
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            api_key: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
        }),
    )
    .await;

    let config = voice_config(&running, &token).await;
    let names: Vec<&str> = config["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["model"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["gpt-4o-transcribe", "whisper-1", "custom-stt"],
        "{config}"
    );
    assert_eq!(config["auto"], config["models"][0]);
    assert_eq!(config["models"][0]["provider_scope"], json!("space"));
    assert_eq!(config["models"][0]["provider_name"], json!("Space Voice"));
    assert_eq!(config["models"][2]["display_name"], json!("custom-stt"));

    // A Personal Model outranks every Space Model; within one scope the
    // preference list orders the Models.
    add_stt_personal(
        &mut socket,
        "Personal Voice",
        "http://127.0.0.1:9/v1",
        "whisper-large-v3",
        None,
    )
    .await;
    let config = voice_config(&running, &token).await;
    let names: Vec<&str> = config["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["model"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "whisper-large-v3",
            "gpt-4o-transcribe",
            "whisper-1",
            "custom-stt"
        ],
        "{config}"
    );
    assert_eq!(config["models"][0]["provider_scope"], json!("personal"));
    assert_eq!(config["auto"], config["models"][0]);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn upstream_failures_map_to_stable_refusals_without_ledger_rows() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Status(
        401,
        r#"{"error":{"message":"bad key"}}"#.to_owned(),
    ))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_stt_space(
        &mut socket,
        "Space Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(1_000_000, 1_000_000, None)),
    )
    .await;

    let response = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], json!("unavailable"));
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("rejected its credential"),
        "{error}"
    );

    stt.set_reply(SttReply::Status(500, "upstream failed".to_owned()));
    let response = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], json!("unavailable"));
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("did not answer"),
        "{error}"
    );

    stt.set_reply(SttReply::Status(429, "slow down".to_owned()));
    let response = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], json!("rate_limited"));
    assert!(
        error["message"].as_str().unwrap().contains("busy"),
        "{error}"
    );

    stt.set_reply(SttReply::Json(json!({"usage": {}})));
    let response = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_GATEWAY);
    assert_eq!(
        response.json::<Value>().await.unwrap()["code"],
        json!("unavailable")
    );

    assert!(ledger_rows(&running, owner).await.is_empty());
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_transcriptions_for_one_account_are_rate_limited() {
    let (_directory, running, mut socket, token, _owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Json(json!({"text": "first"}))).await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_stt_space(
        &mut socket,
        "Space Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(1_000_000, 1_000_000, None)),
    )
    .await;
    let (arrived, release) = stt.hold_next();
    let endpoint = format!("{}/api/voice/transcribe", running.url());
    let first_token = token.clone();
    let first = tokio::spawn(async move {
        send_voice(
            &endpoint,
            Some(&first_token),
            Some("audio/webm"),
            b"first-audio".to_vec(),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the first request reaches the Provider");

    let second = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"second-audio".to_vec(),
    )
    .await;
    assert_eq!(second.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    let error: Value = second.json().await.unwrap();
    assert_eq!(error["code"], json!("rate_limited"));
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("already in progress"),
        "{error}"
    );
    assert_eq!(stt.request_count(), 1);

    release.notify_one();
    let response = first.await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap()["text"],
        json!("first")
    );

    // After the first call finishes the Account may transcribe again.
    stt.set_reply(SttReply::Json(json!({"text": "after"})));
    let response = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"third-audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// ---------------------------------------------------------------------------
// Deployment-scoped hosted Models
// ---------------------------------------------------------------------------

fn credit_summary(
    granted_micro_usd: u64,
    spent_micro_usd: u64,
    suspended: bool,
    global_paused: bool,
) -> AccountCreditSummary {
    let remaining = granted_micro_usd.saturating_sub(spent_micro_usd);
    AccountCreditSummary {
        granted_micro_usd,
        spent_micro_usd,
        compute_spent_micro_usd: 0,
        model_spent_micro_usd: spent_micro_usd,
        remaining_micro_usd: remaining,
        suspended,
        global_paused,
        low_credit: granted_micro_usd > 0 && remaining.saturating_mul(5) < granted_micro_usd,
        exhausted: remaining == 0 || suspended || global_paused,
        billing_support_url: None,
    }
}

struct FakeDelegated {
    catalog: DeploymentModelCatalog,
    runtime: DeploymentModelRuntime,
    credit: std::sync::Mutex<Option<AccountCreditSummary>>,
    debits: std::sync::Mutex<Vec<DeploymentUsageDebit>>,
}

impl DelegatedModels for FakeDelegated {
    fn catalog(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        let catalog = self.catalog.clone();
        Box::pin(async move { Ok(catalog) })
    }

    fn resolve_runtime(
        &self,
        _space_id: Id,
        model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
        let runtime = if model_id == self.runtime.model.id {
            Some(self.runtime.clone())
        } else {
            self.catalog
                .models
                .iter()
                .find(|model| model.id == model_id)
                .map(|model| DeploymentModelRuntime {
                    provider: self.runtime.provider.clone(),
                    model: model.clone(),
                    api_key: self.runtime.api_key.clone(),
                })
        };
        Box::pin(async move { Ok(runtime) })
    }

    fn account_credit(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<AccountCreditSummary>, String>> {
        let credit = self.credit.lock().unwrap().clone();
        Box::pin(async move { Ok(credit) })
    }

    fn record_debit(&self, debit: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>> {
        self.debits.lock().unwrap().push(debit);
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn deployment_model_transcribes_calls_its_runtime_and_enforces_credit() {
    let stt = FakeStt::start(SttReply::Json(json!({
        "text": "hosted words",
        "usage": {"input_tokens": 1000, "output_tokens": 500}
    })))
    .await;
    let catalog_provider_id = Id::new();
    let catalog_model_id = Id::new();
    let provider: ProviderView = serde_json::from_value(json!({
        "id": catalog_provider_id,
        "protocol": "chat_completions",
        "base_url": "https://hosted.invalid/v1",
        "name": "Hosted Voice",
        "enabled": true,
        "scope": "deployment",
    }))
    .unwrap();
    let model: ModelView = serde_json::from_value(json!({
        "id": catalog_model_id,
        "provider": catalog_provider_id,
        "name": "gpt-4o-transcribe",
        "context_limit": 16000,
        "max_output": 2000,
        "reads_images": false,
        "thinks": false,
        "tools": false,
        "speech": "transcribe",
        "scope": "deployment",
        "pricing": {"input": 1000000, "output": 2000000},
        "is_default": false,
        "display_name": "GPT-4o Transcribe"
    }))
    .unwrap();
    let runtime_provider: ProviderView = serde_json::from_value(json!({
        "id": catalog_provider_id,
        "protocol": "chat_completions",
        "base_url": stt.base_url,
        "name": "Hosted Voice",
        "enabled": true,
        "scope": "deployment",
    }))
    .unwrap();
    let runtime_model: ModelView = serde_json::from_value(json!({
        "id": catalog_model_id,
        "provider": catalog_provider_id,
        "name": "gpt-4o-transcribe",
        "context_limit": 16000,
        "max_output": 2000,
        "reads_images": false,
        "thinks": false,
        "tools": false,
        "speech": "transcribe",
        "scope": "deployment",
        "pricing": {"input": 1000000, "output": 2000000},
        "is_default": false,
        "display_name": "GPT-4o Transcribe"
    }))
    .unwrap();
    let tts_model_id = Id::new();
    let tts_model: ModelView = serde_json::from_value(json!({
        "id": tts_model_id,
        "provider": catalog_provider_id,
        "name": "tts-1",
        "context_limit": 16000,
        "max_output": 2000,
        "reads_images": false,
        "thinks": false,
        "tools": false,
        "speech": "synthesize",
        "scope": "deployment",
        "pricing": {"input": 0, "output": 0, "tts_per_million_chars": 15_000_000},
        "is_default": false,
        "display_name": "TTS"
    }))
    .unwrap();
    let stub = Arc::new(FakeDelegated {
        catalog: DeploymentModelCatalog {
            providers: vec![provider],
            models: vec![model, tts_model],
            default_model_id: None,
            funded: true,
            ever_funded: true,

            web_search: Default::default(),
        },
        runtime: DeploymentModelRuntime {
            provider: runtime_provider,
            model: runtime_model,
            api_key: "sk-hosted-voice".to_owned(),
        },
        credit: std::sync::Mutex::new(Some(credit_summary(10_000_000, 0, false, false))),
        debits: std::sync::Mutex::new(Vec::new()),
    });

    let directory = tempfile::tempdir().unwrap();
    let space_id = Id::new();
    let policy =
        DeploymentPolicy::resolve(DeploymentMode::Local, false, None, false, false, Some(1))
            .unwrap();
    let mut options = SpaceOptions::from_env_for_test(test_home(directory.path())).unwrap();
    options.public_url = None;
    options.workers = WorkerPlan::LocalOnly;
    options.proxy = ProxyConfig::local_for_test();
    options.database_plan = Some(DatabasePlan::Sqlite);
    let delegated: Arc<dyn DelegatedModels> = stub.clone();
    options.delegated = Some(DelegatedSpaceOptions {
        authority: Arc::new(TestSessionAuthority),
        directory: Arc::new(TestSpaceDirectory),
        space_id: Some(space_id.to_string()),
        policy,
        cluster_node: None,
        database: None,
        space_id_override: None,
        storage: None,
        shared: None,
        models: Some(delegated),
        deployment_plugins: None,
        deployment_flags: None,
        hosted_compute: None,
    });
    let running = neha_space::test_support::server::start_with_options_for_test(options, 0)
        .await
        .unwrap();
    let (mut socket, token) = admin(&running, "").await;
    let owner = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account
        .id;

    let config = voice_config(&running, &token).await;
    assert_eq!(config["available"], json!(true), "{config}");
    assert_eq!(config["auto"]["model_id"], json!(catalog_model_id));
    assert_eq!(config["auto"]["provider_scope"], json!("deployment"));
    assert_eq!(config["models"].as_array().unwrap().len(), 1);

    let response = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"hosted-audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"raw_text": "hosted words", "text": "hosted words"})
    );
    let requests = stt.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer sk-hosted-voice")
    );
    let rows = ledger_rows(&running, owner).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.call_kind, UsageCallKind::Transcribe);
    assert_eq!(row.provider_scope, ProviderScope::Deployment);
    assert_eq!(row.provider_id, catalog_provider_id);
    assert_eq!(row.model_name, "gpt-4o-transcribe");
    assert_eq!(row.cost_micro_usd, 2000);
    assert_eq!(row.pricing_status, PricingStatus::Priced);
    assert!(row.deployment_synced);
    {
        let debits = stub.debits.lock().unwrap();
        assert_eq!(debits.len(), 1);
        assert_eq!(debits[0].space_id, space_id);
        assert_eq!(debits[0].provider_id, catalog_provider_id);
        assert_eq!(debits[0].model_id, Some(catalog_model_id));
        assert_eq!(debits[0].cost_micro_usd, 2000);
    }

    // Exhausted Deployment credit refuses before the upstream call and writes no row.
    *stub.credit.lock().unwrap() = Some(credit_summary(10_000_000, 10_000_000, false, false));
    let response = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"hosted-audio-2".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], json!("quota"), "{error}");
    assert_eq!(stt.request_count(), 1);
    assert_eq!(ledger_rows(&running, owner).await.len(), 1);
    assert_eq!(stub.debits.lock().unwrap().len(), 1);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// ---------------------------------------------------------------------------
// Read-aloud: scripted text-to-speech Provider
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RecordedTts {
    authorization: Option<String>,
    cartesia_version: Option<String>,
    /// The JSON body the Provider received.
    body: Value,
}

/// The audio a scripted Provider streams.
#[derive(Clone, Default)]
struct TtsChunks {
    /// The audio bytes, in order.
    chunks: Vec<Vec<u8>>,
    /// The `response_format` this Provider refuses with 400 before any audio.
    refuse_format: Option<&'static str>,
    /// How long the Provider waits before every chunk after the first.
    chunk_delay: Option<Duration>,
    /// The chunk a held request waits before: 0 holds before the response
    /// headers, 1 holds after the first chunk.
    hold_at: usize,
}

#[derive(Clone)]
enum TtsReply {
    Chunks(TtsChunks),
    Status(u16, String),
}

#[derive(Clone)]
struct TtsState {
    cartesia: bool,
    requests: Arc<std::sync::Mutex<Vec<RecordedTts>>>,
    reply: Arc<std::sync::Mutex<TtsReply>>,
    hold: Arc<std::sync::Mutex<Option<Arc<Hold>>>>,
    /// Set once a client dropped its stream before the last chunk.
    cancelled: Arc<AtomicBool>,
    cancelled_notify: Arc<Notify>,
}

struct FakeTts {
    base_url: String,
    requests: Arc<std::sync::Mutex<Vec<RecordedTts>>>,
    reply: Arc<std::sync::Mutex<TtsReply>>,
    hold: Arc<std::sync::Mutex<Option<Arc<Hold>>>>,
    cancelled: Arc<AtomicBool>,
    cancelled_notify: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeTts {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeTts {
    async fn start(reply: TtsReply) -> Self {
        Self::start_with(reply, false).await
    }

    async fn start_cartesia(reply: TtsReply) -> Self {
        Self::start_with(reply, true).await
    }

    async fn start_with(reply: TtsReply, cartesia: bool) -> Self {
        let state = TtsState {
            cartesia,
            requests: Arc::new(std::sync::Mutex::new(Vec::new())),
            reply: Arc::new(std::sync::Mutex::new(reply)),
            hold: Arc::new(std::sync::Mutex::new(None)),
            cancelled: Arc::new(AtomicBool::new(false)),
            cancelled_notify: Arc::new(Notify::new()),
        };
        let route = if cartesia {
            "/tts/bytes"
        } else {
            "/v1/audio/speech"
        };
        let app = Router::new()
            .route(route, post(tts_handler))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: if cartesia {
                format!("http://{addr}")
            } else {
                format!("http://{addr}/v1")
            },
            requests: state.requests,
            reply: state.reply,
            hold: state.hold,
            cancelled: state.cancelled,
            cancelled_notify: state.cancelled_notify,
            task,
        }
    }

    fn set_reply(&self, reply: TtsReply) {
        *self.reply.lock().unwrap() = reply;
    }

    fn hold_next(&self) -> (Arc<Notify>, Arc<Notify>) {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.hold.lock().unwrap() = Some(Arc::new(Hold {
            arrived: Arc::clone(&arrived),
            release: Arc::clone(&release),
        }));
        (arrived, release)
    }

    fn requests(&self) -> Vec<RecordedTts> {
        self.requests.lock().unwrap().clone()
    }

    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

/// Marks a Provider stream as cancelled when it is dropped before its end.
struct CancelOnDrop(TtsState, bool);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if !self.1 {
            self.0.cancelled.store(true, Ordering::SeqCst);
            self.0.cancelled_notify.notify_one();
        }
    }
}

async fn tts_handler(
    AxumState(state): AxumState<TtsState>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let requested = if state.cartesia {
        match body["output_format"]["container"].as_str() {
            Some("raw") => "pcm",
            Some("mp3") => "mp3",
            _ => "",
        }
    } else {
        body["response_format"].as_str().unwrap_or_default()
    }
    .to_owned();
    state.requests.lock().unwrap().push(RecordedTts {
        authorization: headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        cartesia_version: headers
            .get("cartesia-version")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body,
    });
    let reply = state.reply.lock().unwrap().clone();
    let audio = match reply {
        TtsReply::Chunks(audio) => audio,
        TtsReply::Status(status, body) => {
            return (StatusCode::from_u16(status).unwrap(), body).into_response();
        }
    };
    if audio
        .refuse_format
        .is_some_and(|format| format == requested)
    {
        if state.cartesia {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({
                    "message": format!("{requested} is not supported"),
                    "error_code": "invalid_format",
                })),
            )
                .into_response();
        }
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": format!("{requested} is not supported")}})),
        )
            .into_response();
    }
    let hold = state.hold.lock().unwrap().take();
    let hold = match hold {
        Some(hold) if audio.hold_at == 0 => {
            hold.arrived.notify_one();
            hold.release.notified().await;
            None
        }
        other => other,
    };
    let total = audio.chunks.len();
    let stream = futures_util::stream::unfold(
        (
            audio.chunks.into_iter(),
            audio.chunk_delay,
            audio.hold_at,
            hold,
            CancelOnDrop(state.clone(), total == 0),
        ),
        move |(mut chunks, delay, hold_at, mut hold, mut guard)| async move {
            let chunk = chunks.next()?;
            let emitted = total - chunks.len() - 1;
            if emitted >= hold_at
                && let Some(hold) = hold.take()
            {
                hold.arrived.notify_one();
                hold.release.notified().await;
            }
            if emitted > 0
                && let Some(delay) = delay
            {
                tokio::time::sleep(delay).await;
            }
            if chunks.len() == 0 {
                guard.1 = true;
            }
            Some((
                Ok::<Vec<u8>, std::io::Error>(chunk),
                (chunks, delay, hold_at, hold, guard),
            ))
        },
    );
    Response::builder()
        .header(CONTENT_TYPE, "application/octet-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

fn tts_pricing(per_million_chars: u64) -> ModelPricing {
    ModelPricing {
        tts_per_million_chars: Some(per_million_chars),
        ..ModelPricing::free()
    }
}

async fn add_tts_space(
    socket: &mut Socket,
    name: &str,
    base_url: &str,
    model: &str,
    pricing: Option<ModelPricing>,
) -> (Id, Id) {
    add_stt_space(socket, name, base_url, model, pricing).await
}

async fn add_tts_personal(
    socket: &mut Socket,
    name: &str,
    base_url: &str,
    model: &str,
    pricing: Option<ModelPricing>,
) -> (Id, Id) {
    add_stt_personal(socket, name, base_url, model, pricing).await
}

async fn create_bot(socket: &mut Socket, name: &str) -> Id {
    let bot = command(
        socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            name: name.to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
            description: None,
        }),
    )
    .await;
    serde_json::from_value(bot["bot"]["id"].clone()).unwrap()
}

/// Posts one read-aloud request and returns the whole response.
async fn speech(
    running: &Running,
    token: &str,
    body: Value,
) -> (reqwest::StatusCode, reqwest::header::HeaderMap, Bytes) {
    let response = http_client()
        .post(format!("{}/api/voice/speech", running.url()))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.bytes().await.unwrap();
    (status, headers, bytes)
}

/// Posts one read-aloud request expected to fail, and returns its status,
/// code, and message.
async fn speech_refusal(
    running: &Running,
    token: &str,
    body: Value,
) -> (reqwest::StatusCode, String, String) {
    let (status, _, bytes) = speech(running, token, body).await;
    let error: Value = serde_json::from_slice(&bytes).unwrap();
    (
        status,
        error["code"].as_str().unwrap().to_owned(),
        error["message"].as_str().unwrap().to_owned(),
    )
}

fn speech_rows(rows: &[UsageRecordRow]) -> Vec<&UsageRecordRow> {
    rows.iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_endpoint_requires_authentication() {
    let (_directory, running, _invite) = running().await;
    let response = http_client()
        .post(format!("{}/api/voice/speech", running.url()))
        .json(&json!({"text": "hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], json!("unauthorized"));
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_streams_pcm_chunks_and_attributes_the_bot() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let chunks: Vec<Vec<u8>> = vec![
        b"\x01\x00".to_vec(),
        b"\x02\x00\xff\x7f".to_vec(),
        b"\x00\x00".to_vec(),
    ];
    let tts = FakeTts::start(TtsReply::Chunks(TtsChunks {
        chunks: chunks.clone(),
        hold_at: 1,
        ..TtsChunks::default()
    }))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    let (provider_id, _) = add_tts_space(
        &mut socket,
        "Space TTS",
        &tts.base_url,
        "tts-1",
        Some(tts_pricing(15_000_000)),
    )
    .await;
    let bot = create_bot(&mut socket, "Research Bot").await;
    let message_id = Id::new();

    let (arrived, release) = tts.hold_next();
    let mut response = http_client()
        .post(format!("{}/api/voice/speech", running.url()))
        .bearer_auth(&token)
        .json(&json!({
            "text": "Hello there.",
            "bot_id": bot,
            "message_id": message_id,
            "voice": "alloy",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let headers = response.headers().clone();
    assert_eq!(
        headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/octet-stream")
    );
    assert_eq!(
        headers
            .get("x-voice-audio-format")
            .and_then(|value| value.to_str().ok()),
        Some("pcm")
    );
    assert_eq!(
        headers
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );

    // The Provider sent its first chunk and holds the rest; the client
    // already has that chunk, so the audio is streamed, not buffered.
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the Provider streams before it finishes");
    let first = tokio::time::timeout(Duration::from_secs(5), response.chunk())
        .await
        .expect("the first chunk reaches the client while the Provider holds the rest")
        .unwrap()
        .unwrap();
    assert_eq!(first.as_ref(), chunks[0].as_slice());
    release.notify_one();
    let mut rest = Vec::new();
    while let Some(chunk) = response.chunk().await.unwrap() {
        rest.extend_from_slice(&chunk);
    }
    let expected_rest: Vec<u8> = chunks[1..].concat();
    assert_eq!(rest, expected_rest, "every later byte arrives in order");

    let requests = tts.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer sk-voice-test")
    );
    assert_eq!(
        requests[0].body,
        json!({
            "model": "tts-1",
            "input": "Hello there.",
            "response_format": "pcm",
            "voice": "alloy",
        }),
        "a short reply is read as written, in the requested voice"
    );

    let rows = ledger_rows(&running, owner).await;
    let spoken_rows = speech_rows(&rows);
    assert_eq!(spoken_rows.len(), 1, "{rows:?}");
    let row = spoken_rows[0];
    assert_eq!(row.acting_user_id, owner);
    assert_eq!(row.provider_scope, ProviderScope::Space);
    assert_eq!(row.provider_id, provider_id);
    assert_eq!(row.model_name, "tts-1");
    assert_eq!(
        row.usage.uncached_input, 0,
        "a streamed reply reports no tokens"
    );
    assert_eq!(row.usage.output, 0);
    // 12 characters at $15 per million: 12 * 15 = 180 micro-USD.
    assert_eq!(row.cost_micro_usd, 180);
    assert_eq!(row.pricing_status, PricingStatus::Priced);
    assert_eq!(row.bot_id, Some(bot));
    assert_eq!(row.bot_name.as_deref(), Some("Research Bot"));
    assert_eq!(row.run_id, None);
    assert!(row.idempotency_key.starts_with("assist:speech:"));

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn non_openai_tts_models_use_the_provider_default_voice() {
    let (_directory, running, mut socket, token, _owner) = owner_setup().await;
    let tts = FakeTts::start(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"\x01\x00".to_vec()],
        ..TtsChunks::default()
    }))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_tts_space(
        &mut socket,
        "Space TTS",
        &tts.base_url,
        "cosyvoice-v2",
        Some(tts_pricing(15_000_000)),
    )
    .await;

    let (status, _, bytes) = speech(&running, &token, json!({"text": "Hello there."})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(bytes.as_ref(), [1, 0]);
    let requests = tts.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].body.get("voice").is_none(),
        "a non-OpenAI TTS Model keeps its Provider's default voice"
    );

    let (status, _, _) = speech(
        &running,
        &token,
        json!({"text": "Hello there.", "voice": "longxiaochun"}),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let requests = tts.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].body["voice"],
        json!("longxiaochun"),
        "an explicit voice identifier passes through unchanged"
    );
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_candidates_use_explicit_speech_roles_and_override_name_fallback() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Json(json!({
        "text": "explicit role",
        "usage": {"input_tokens": 100_000, "output_tokens": 50_000}
    })))
    .await;
    let declaration = |name: &str, speech: SpeechRole| ModelDeclaration {
        name: name.to_owned(),
        overrides: ModelOverrides {
            context_limit: Some(16_000),
            max_output: Some(2_000),
            reads_images: Some(false),
            tools: Some(false),
            thinking: None,
            pricing: Some(priced(1_000_000, 2_000_000, None)),
            speech: Some(speech),
            enabled: None,
        },
    };
    let (provider, models) = add_provider(
        &mut socket,
        provider_add(
            "Explicit Voice",
            &stt.base_url,
            vec![
                declaration("custom-voice", SpeechRole::Transcribe),
                declaration("whisper-1", SpeechRole::Synthesize),
            ],
            None,
            false,
        ),
    )
    .await;
    let (custom_voice, overridden_whisper) = (models[0], models[1]);

    let config = voice_config(&running, &token).await;
    let transcribe: Vec<Value> = config["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["model_id"].clone())
        .collect();
    assert_eq!(
        transcribe,
        vec![json!(custom_voice)],
        "a non-name Model with an explicit transcription role is a candidate, and the name fallback is overridden"
    );
    let synthesize: Vec<Value> = config["tts"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["model_id"].clone())
        .collect();
    assert_eq!(
        synthesize,
        vec![json!(overridden_whisper)],
        "an explicit synthesis role overrides a transcriber name"
    );

    // The dictation route accepts the non-name explicit transcription Model.
    let response = post_voice(
        &running,
        Some(&token),
        &format!("?provider={provider}&model={custom_voice}"),
        Some("audio/webm"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["text"], json!("explicit role"));
    assert_eq!(transcribe_rows(&running, owner).await.len(), 1);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn cartesia_speech_uses_http_bytes_shape_voice_and_price() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let tts = FakeTts::start_cartesia(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"\x01\x00".to_vec()],
        ..TtsChunks::default()
    }))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_tts_space(
        &mut socket,
        "Cartesia",
        &tts.base_url,
        "sonic-3.6-2026-08-27",
        Some(tts_pricing(65_000_000)),
    )
    .await;

    let (status, headers, bytes) = speech(&running, &token, json!({"text": "Hello there."})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(
        headers
            .get("x-voice-audio-format")
            .and_then(|value| value.to_str().ok()),
        Some("pcm")
    );
    assert_eq!(bytes.as_ref(), [1, 0]);
    let requests = tts.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer sk-voice-test")
    );
    assert_eq!(requests[0].cartesia_version.as_deref(), Some("2026-08-14"));
    assert_eq!(
        requests[0].body,
        json!({
            "model_id": "sonic-3.6-2026-08-27",
            "transcript": "Hello there.",
            "voice": {"id": "db6b0ed5-d5d3-463d-ae85-518a07d3c2b4"},
            "output_format": {
                "container": "raw",
                "encoding": "pcm_s16le",
                "sample_rate": 24000,
            },
        })
    );
    let rows = ledger_rows(&running, owner).await;
    let spoken_rows = speech_rows(&rows);
    assert_eq!(spoken_rows.len(), 1);
    let row = spoken_rows[0];
    assert_eq!(row.model_name, "sonic-3.6-2026-08-27");
    assert_eq!(row.provider_scope, ProviderScope::Space);
    // 12 characters at $65 per million: 12 * 65 = 780 micro-USD.
    assert_eq!(row.cost_micro_usd, 780);
    assert_eq!(row.pricing_status, PricingStatus::Priced);

    // A legacy OpenAI voice saved on a device is ignored for Cartesia.
    let (status, _, _) = speech(
        &running,
        &token,
        json!({"text": "Hello there.", "voice": "alloy"}),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(
        tts.requests()[1].body["voice"]["id"],
        json!("db6b0ed5-d5d3-463d-ae85-518a07d3c2b4")
    );

    // A real Cartesia voice id passes through.
    let (status, _, _) = speech(
        &running,
        &token,
        json!({"text": "Hello there.", "voice": "my-custom-voice"}),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(
        tts.requests()[2].body["voice"]["id"],
        json!("my-custom-voice")
    );

    // MP3 maps to Cartesia's mp3 output_format shape.
    let (status, headers, _) = speech(
        &running,
        &token,
        json!({"text": "Hello there.", "format": "mp3"}),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(
        headers
            .get("x-voice-audio-format")
            .and_then(|value| value.to_str().ok()),
        Some("mp3")
    );
    assert_eq!(
        tts.requests()[3].body["output_format"],
        json!({
            "container": "mp3",
            "sample_rate": 24000,
            "bit_rate": 128000,
        })
    );
    assert_eq!(speech_rows(&ledger_rows(&running, owner).await).len(), 4);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cartesia_speech_falls_back_to_mp3_once() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let mp3 = b"ID3\x00\x00\x00\x00fake-mp3-frame".to_vec();
    let tts = FakeTts::start_cartesia(TtsReply::Chunks(TtsChunks {
        chunks: vec![mp3.clone()],
        refuse_format: Some("pcm"),
        ..TtsChunks::default()
    }))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_tts_space(
        &mut socket,
        "Cartesia",
        &tts.base_url,
        "sonic-3.6-2026-08-27",
        Some(tts_pricing(65_000_000)),
    )
    .await;

    let (status, headers, bytes) = speech(&running, &token, json!({"text": "Hello there."})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(
        headers
            .get("x-voice-audio-format")
            .and_then(|value| value.to_str().ok()),
        Some("mp3")
    );
    assert_eq!(bytes.as_ref(), mp3.as_slice());
    let requests = tts.requests();
    assert_eq!(requests.len(), 2, "pcm, then mp3");
    assert_eq!(requests[0].body["output_format"]["container"], json!("raw"));
    assert_eq!(requests[1].body["output_format"]["container"], json!("mp3"));
    let rows = ledger_rows(&running, owner).await;
    assert_eq!(
        speech_rows(&rows).len(),
        1,
        "only the successful mp3 attempt writes a row"
    );
    assert_eq!(speech_rows(&rows)[0].cost_micro_usd, 780);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cartesia_speech_quota_refusal_writes_no_row_and_calls_nothing() {
    let (_directory, running, mut owner_socket, _owner_token, _owner) = owner_setup().await;
    let tts = FakeTts::start_cartesia(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"pcm".to_vec()],
        ..TtsChunks::default()
    }))
    .await;
    add_chat_default(&mut owner_socket, "http://127.0.0.1:9/v1").await;
    add_tts_space(
        &mut owner_socket,
        "Cartesia",
        &tts.base_url,
        "sonic-3.6-2026-08-27",
        Some(tts_pricing(65_000_000)),
    )
    .await;
    let (member, member_token) = add_joined_member(&running, "Member").await;
    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;

    let (status, code, _) =
        speech_refusal(&running, &member_token, json!({"text": "Hello there."})).await;
    assert_eq!(status, reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code, "quota");
    assert_eq!(tts.request_count(), 0);
    assert!(ledger_rows(&running, member).await.is_empty());
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cartesia_speech_failures_map_without_retry() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let tts = FakeTts::start_cartesia(TtsReply::Status(
        401,
        r#"{"message":"bad key","error_code":"unauthorized"}"#.to_owned(),
    ))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_tts_space(
        &mut socket,
        "Cartesia",
        &tts.base_url,
        "sonic-3.6-2026-08-27",
        Some(tts_pricing(65_000_000)),
    )
    .await;

    for (status, body, expected_status, expected_code, expected_message, requests) in [
        (
            401,
            r#"{"message":"bad key","error_code":"unauthorized"}"#.to_owned(),
            reqwest::StatusCode::BAD_GATEWAY,
            "unavailable",
            "rejected its credential",
            1,
        ),
        (
            403,
            r#"{"title":"forbidden key","error_code":"forbidden"}"#.to_owned(),
            reqwest::StatusCode::BAD_GATEWAY,
            "unavailable",
            "rejected its credential",
            2,
        ),
        (
            429,
            r#"{"message":"slow down"}"#.to_owned(),
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "busy",
            3,
        ),
        (
            500,
            r#"{"error_code":"internal"}"#.to_owned(),
            reqwest::StatusCode::BAD_GATEWAY,
            "unavailable",
            "did not answer",
            4,
        ),
        (
            400,
            r#"{"message":"unsupported","error_code":"invalid_format"}"#.to_owned(),
            reqwest::StatusCode::BAD_GATEWAY,
            "unavailable",
            "refused the request",
            6,
        ),
    ] {
        tts.set_reply(TtsReply::Status(status, body));
        let (got_status, code, message) =
            speech_refusal(&running, &token, json!({"text": "Hello there."})).await;
        assert_eq!(got_status, expected_status, "{message}");
        assert_eq!(code, expected_code, "{message}");
        assert!(message.contains(expected_message), "{message}");
        assert!(
            !message.contains("bad key"),
            "no Provider text leaks: {message}"
        );
        assert_eq!(
            tts.request_count(),
            requests,
            "status {status}: only a pcm 400 retries as mp3"
        );
    }
    assert!(ledger_rows(&running, owner).await.is_empty());
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cartesia_speech_disconnect_cancels_upstream_and_keeps_its_row() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let tts = FakeTts::start_cartesia(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"\x01\x00".to_vec(), b"\x02\x00".to_vec()],
        hold_at: 1,
        ..TtsChunks::default()
    }))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_tts_space(
        &mut socket,
        "Cartesia",
        &tts.base_url,
        "sonic-3.6-2026-08-27",
        Some(tts_pricing(65_000_000)),
    )
    .await;

    let (arrived, _release) = tts.hold_next();
    let mut response = http_client()
        .post(format!("{}/api/voice/speech", running.url()))
        .bearer_auth(&token)
        .json(&json!({"text": "Hello there."}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("Cartesia sends the first chunk and holds the rest");
    let first = response.chunk().await.unwrap().unwrap();
    assert_eq!(first.as_ref(), [1, 0]);
    drop(response);
    tokio::time::timeout(Duration::from_secs(5), tts.cancelled_notify.notified())
        .await
        .expect("dropping the client response cancels the Cartesia read");
    assert!(tts.cancelled.load(Ordering::SeqCst));
    assert_eq!(
        speech_rows(&ledger_rows(&running, owner).await).len(),
        1,
        "the row written after 2xx stays even when the listener disconnects"
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_requests_mp3_and_falls_back_from_pcm_once() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let mp3 = b"ID3\x00\x00\x00\x00fake-mp3-frame".to_vec();
    let tts = FakeTts::start(TtsReply::Chunks(TtsChunks {
        chunks: vec![mp3.clone()],
        refuse_format: Some("pcm"),
        ..TtsChunks::default()
    }))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_tts_space(
        &mut socket,
        "Space TTS",
        &tts.base_url,
        "tts-1",
        Some(tts_pricing(15_000_000)),
    )
    .await;

    // A client that asks for mp3 gets it without a pcm attempt.
    let (status, headers, bytes) = speech(
        &running,
        &token,
        json!({"text": "Hello there.", "format": "mp3"}),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(
        headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("audio/mpeg")
    );
    assert_eq!(
        headers
            .get("x-voice-audio-format")
            .and_then(|value| value.to_str().ok()),
        Some("mp3")
    );
    assert_eq!(bytes.as_ref(), mp3.as_slice());
    let requests = tts.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].body["response_format"], json!("mp3"));
    assert_eq!(
        requests[0].body["voice"],
        json!("alloy"),
        "an omitted voice falls back to the provider-safe default"
    );

    // The default pcm refused with 400: one mp3 retry serves the reply and
    // the header names the format actually served.
    let (status, headers, bytes) = speech(&running, &token, json!({"text": "Hello there."})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(
        headers
            .get("x-voice-audio-format")
            .and_then(|value| value.to_str().ok()),
        Some("mp3")
    );
    assert_eq!(bytes.as_ref(), mp3.as_slice());
    let requests = tts.requests();
    assert_eq!(requests.len(), 3, "pcm, then mp3");
    assert_eq!(requests[1].body["response_format"], json!("pcm"));
    assert_eq!(requests[2].body["response_format"], json!("mp3"));
    assert_eq!(
        speech_rows(&ledger_rows(&running, owner).await).len(),
        2,
        "the refused pcm attempt writes no row; the mp3 retry writes one"
    );

    // An explicit pcm request falls back the same way.
    let (status, headers, _) = speech(
        &running,
        &token,
        json!({"text": "Hello there.", "format": "pcm"}),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(
        headers
            .get("x-voice-audio-format")
            .and_then(|value| value.to_str().ok()),
        Some("mp3")
    );
    assert_eq!(tts.request_count(), 5);
    assert_eq!(speech_rows(&ledger_rows(&running, owner).await).len(), 3);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_summarizes_long_or_code_replies_and_falls_back_to_stripped_text() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let tts = FakeTts::start(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"pcm".to_vec()],
        ..TtsChunks::default()
    }))
    .await;
    let chat = FakeChat::start(ChatReply::Sse("Spoken summary.".to_owned())).await;
    add_chat_default(&mut socket, &chat.base_url).await;
    add_tts_space(
        &mut socket,
        "Space TTS",
        &tts.base_url,
        "tts-1",
        Some(tts_pricing(15_000_000)),
    )
    .await;
    let bot = create_bot(&mut socket, "Research Bot").await;

    // Short prose is read as written, without asking the chat Model.
    let (status, _, _) = speech(&running, &token, json!({"text": "Short reply."})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(tts.request_count(), 1);
    assert_eq!(tts.requests()[0].body["input"], json!("Short reply."));
    assert!(
        chat.requests().is_empty(),
        "a short reply needs no spoken script"
    );

    // A long reply becomes a spoken script first: the chat Model sees the
    // names and the reply, and the Provider reads only the script.
    let long = "Finding one. ".repeat(60).trim_end().to_owned();
    let (status, _, _) = speech(&running, &token, json!({"text": long, "bot_id": bot})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let requests = chat.requests();
    assert_eq!(requests.len(), 1, "one summary per read-aloud call");
    assert_eq!(requests[0]["messages"][0]["role"], json!("system"));
    assert!(
        requests[0]["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("read aloud"),
        "{}",
        requests[0]["messages"][0]["content"]
    );
    let user = requests[0]["messages"][1]["content"].as_str().unwrap();
    let names = user.lines().next().unwrap_or_default();
    assert!(
        names.starts_with("Names: ") && names.contains("Research Bot"),
        "the readable Bot names are listed: {names}"
    );
    assert!(user.contains(&format!("Reply: {long}")), "{user}");
    assert_eq!(requests[0]["max_tokens"].as_u64(), Some(779));
    assert_eq!(tts.requests()[1].body["input"], json!("Spoken summary."));
    let rows = ledger_rows(&running, owner).await;
    let spoken_rows = speech_rows(&rows);
    assert_eq!(spoken_rows.len(), 2);
    // "Spoken summary." is 15 characters: 15 * 15 = 225 micro-USD.
    assert_eq!(spoken_rows[1].cost_micro_usd, 225);
    assert_eq!(spoken_rows[1].bot_id, Some(bot));
    assert_eq!(
        rows.iter()
            .filter(|row| row.call_kind == UsageCallKind::Review)
            .count(),
        1,
        "the summary call is metered as an assist call"
    );

    // A code fence or a table asks for a script even in a short reply.
    for text in [
        "Run this:\n```sh\ncargo test\n```\nthen report.",
        "| Step | Status |\n| --- | --- |\n| build | ok |",
    ] {
        let (status, _, _) = speech(&running, &token, json!({"text": text})).await;
        assert_eq!(status, reqwest::StatusCode::OK);
    }
    assert_eq!(chat.requests().len(), 3);
    assert!(
        tts.requests()[2..]
            .iter()
            .all(|request| request.body["input"] == json!("Spoken summary."))
    );

    // A failed, blank, or runaway script reads the Markdown-stripped reply.
    let prose = format!(
        "{}\n```js\nlet x = 1;\n```\n{}",
        "a".repeat(300),
        "b".repeat(300)
    );
    let stripped = format!("{}\n{}", "a".repeat(300), "b".repeat(300));
    chat.set_reply(ChatReply::Status(500));
    let (status, _, _) = speech(&running, &token, json!({"text": prose})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert!(
        chat.requests().len() >= 4,
        "the failed summary was attempted (the Model client may retry a 5xx)"
    );
    assert_eq!(tts.requests()[4].body["input"], json!(stripped));

    chat.set_reply(ChatReply::Sse("  \n".to_owned()));
    let (status, _, _) = speech(&running, &token, json!({"text": prose})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(tts.requests()[5].body["input"], json!(stripped));

    chat.set_reply(ChatReply::Sse("s".repeat(2000)));
    let (status, _, _) = speech(&running, &token, json!({"text": prose})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(
        tts.requests()[6].body["input"],
        json!(stripped),
        "a script longer than the reply is not trusted"
    );
    assert_eq!(
        speech_rows(&ledger_rows(&running, owner).await).len(),
        7,
        "every Provider attempt writes its own row"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_validation_rejects_bad_requests_before_the_provider() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let tts = FakeTts::start(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"pcm".to_vec()],
        ..TtsChunks::default()
    }))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;

    // No synthesis Model: a clear refusal the client recognizes.
    let (status, _, message) = speech_refusal(&running, &token, json!({"text": "hello"})).await;
    assert_eq!(status, reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        message,
        "no speech synthesis Model is connected; add one in Models settings"
    );

    let (provider, model) = add_tts_space(
        &mut socket,
        "Space TTS",
        &tts.base_url,
        "tts-1",
        Some(tts_pricing(15_000_000)),
    )
    .await;
    let (member, member_token) = add_joined_member(&running, "Member").await;
    let mut member_socket = open_socket(&running, &member_token).await;
    let member_bot = create_bot(&mut member_socket, "Member Bot").await;

    let too_long = "x".repeat(4097);
    for (body, expected) in [
        (json!({}), "not a valid speech request"),
        (json!({"text": "   "}), "the text to read is empty"),
        (json!({"text": too_long}), "longer than 4096"),
        (json!({"text": "bad\0text"}), "NUL"),
        (json!({"text": "hi", "format": "wav"}), "pcm or mp3"),
        (json!({"text": "hi", "format": ""}), "pcm or mp3"),
        (
            json!({"text": "hi", "voice": "bad voice!"}),
            "the voice must be",
        ),
        (
            json!({"text": "hi", "voice": "x".repeat(65)}),
            "the voice must be",
        ),
        (
            json!({"text": "hi", "provider": provider}),
            "both provider and model",
        ),
        (
            json!({"text": "hi", "model": model}),
            "both provider and model",
        ),
        (
            json!({"text": "hi", "provider": Id::new(), "model": model}),
            "not available",
        ),
        (
            json!({"text": "hi", "bot_id": Id::new()}),
            "bot_id is not available",
        ),
        (
            json!({"text": "hi", "bot_id": member_bot}),
            "bot_id is not available",
        ),
    ] {
        let (status, code, message) = speech_refusal(&running, &token, body.clone()).await;
        assert_eq!(status, reqwest::StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(code, "invalid_argument", "{body}");
        assert!(message.contains(expected), "{body}: {message}");
    }
    let (status, _, _) = speech(
        &running,
        &token,
        json!({"text": "hi", "provider": "not-an-id", "model": model}),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::BAD_REQUEST);
    let (status, _, _) = speech(&running, &token, json!({"text": "hi", "language": "en"})).await;
    assert_eq!(
        status,
        reqwest::StatusCode::BAD_REQUEST,
        "unknown fields are refused"
    );
    let response = http_client()
        .post(format!("{}/api/voice/speech", running.url()))
        .bearer_auth(&token)
        .header(CONTENT_TYPE, "application/json")
        .body(b"{not json".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let (status, _, _) = speech(
        &running,
        &member_token,
        json!({"text": "hi", "bot_id": member_bot}),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "the Member may read their own Bot"
    );

    // More than the route's 1 MiB allowance is refused before parsing.
    let response = http_client()
        .post(format!("{}/api/voice/speech", running.url()))
        .bearer_auth(&token)
        .header(CONTENT_TYPE, "application/json")
        .body(vec![b'x'; 1024 * 1024 + 1])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], json!("invalid_argument"));
    assert!(
        error["message"].as_str().unwrap().contains("1 MiB"),
        "{error}"
    );
    assert_eq!(
        tts.request_count(),
        1,
        "only the valid request above reached the Provider"
    );
    assert_eq!(ledger_rows(&running, owner).await.len(), 0);
    assert_eq!(ledger_rows(&running, member).await.len(), 1);

    // The character bound is inclusive. The chat default points at dead port 9
    // to prove chat models never satisfy TTS; bound its assist fallback timeout
    // so validation does not wait four seconds for retries.
    neha_space::server::test_support::set_assist_timeout_for_test(
        &running,
        std::time::Duration::from_millis(100),
    );
    let (status, _, _) = speech(&running, &token, json!({"text": "x".repeat(4096)})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let requests = tts.requests();
    assert_eq!(
        requests[requests.len() - 1].body["input"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        4096
    );

    member_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_quota_refusal_writes_no_row_and_calls_no_provider() {
    let (_directory, running, mut owner_socket, _owner_token, _owner) = owner_setup().await;
    let tts = FakeTts::start(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"pcm".to_vec()],
        ..TtsChunks::default()
    }))
    .await;
    let chat = FakeChat::start(ChatReply::Sse("Spoken summary.".to_owned())).await;
    add_chat_default(&mut owner_socket, &chat.base_url).await;
    add_tts_space(
        &mut owner_socket,
        "Space TTS",
        &tts.base_url,
        "tts-1",
        Some(tts_pricing(15_000_000)),
    )
    .await;
    let (member, member_token) = add_joined_member(&running, "Member").await;
    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;

    // A long reply would ask the chat Model first; quota refuses the whole
    // call before any Provider sees a request.
    let long = "Finding one. ".repeat(60);
    let (status, code, _) = speech_refusal(&running, &member_token, json!({"text": long})).await;
    assert_eq!(status, reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code, "quota");
    assert_eq!(tts.request_count(), 0);
    assert!(
        chat.requests().is_empty(),
        "a refused call summarizes nothing"
    );
    assert!(ledger_rows(&running, member).await.is_empty());

    // The Member's own Personal Model is not subject to the Space quota.
    let mut member_socket = open_socket(&running, &member_token).await;
    let (personal_provider, personal_model) = add_tts_personal(
        &mut member_socket,
        "Member TTS",
        &tts.base_url,
        "kokoro",
        Some(tts_pricing(15_000_000)),
    )
    .await;
    let (status, _, _) = speech(
        &running,
        &member_token,
        json!({
            "text": "Personal words.",
            "provider": personal_provider,
            "model": personal_model,
        }),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let rows = ledger_rows(&running, member).await;
    assert_eq!(speech_rows(&rows).len(), 1);
    assert_eq!(rows[0].provider_scope, ProviderScope::Personal);
    assert_eq!(rows[0].model_name, "kokoro");
    assert_eq!(rows[0].bot_id, None, "no Bot named, none attributed");
    // "Personal words." is 15 characters: 15 * 15 = 225 micro-USD.
    assert_eq!(rows[0].cost_micro_usd, 225);

    member_socket.close(None).await.unwrap();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_upstream_failures_map_to_stable_refusals_without_ledger_rows() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let tts = FakeTts::start(TtsReply::Status(
        401,
        r#"{"error":{"message":"bad key"}}"#.to_owned(),
    ))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_tts_space(
        &mut socket,
        "Space TTS",
        &tts.base_url,
        "tts-1",
        Some(tts_pricing(15_000_000)),
    )
    .await;

    for (status, body, expected_status, expected_code, expected_message) in [
        (
            401,
            r#"{"error":{"message":"bad key"}}"#.to_owned(),
            reqwest::StatusCode::BAD_GATEWAY,
            "unavailable",
            "rejected its credential",
        ),
        (
            403,
            r#"{"error":{"message":"forbidden key"}}"#.to_owned(),
            reqwest::StatusCode::BAD_GATEWAY,
            "unavailable",
            "rejected its credential",
        ),
        (
            500,
            "upstream failed".to_owned(),
            reqwest::StatusCode::BAD_GATEWAY,
            "unavailable",
            "did not answer",
        ),
        (
            429,
            "slow down".to_owned(),
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "busy",
        ),
        (
            400,
            r#"{"error":{"message":"unsupported voice"}}"#.to_owned(),
            reqwest::StatusCode::BAD_GATEWAY,
            "unavailable",
            "refused the request",
        ),
    ] {
        tts.set_reply(TtsReply::Status(status, body));
        let (got_status, code, message) =
            speech_refusal(&running, &token, json!({"text": "Hello there."})).await;
        assert_eq!(got_status, expected_status, "{message}");
        assert_eq!(code, expected_code, "{message}");
        assert!(message.contains(expected_message), "{message}");
        assert!(
            !message.contains("bad key"),
            "no Provider text leaks: {message}"
        );
    }
    assert_eq!(
        tts.request_count(),
        6,
        "the 400 pcm attempt was retried once as mp3; 401/403/429/5xx were not"
    );
    assert!(ledger_rows(&running, owner).await.is_empty());

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_speech_for_one_account_is_rate_limited_apart_from_dictation() {
    let (_directory, running, mut socket, token, _owner) = owner_setup().await;
    let stt = FakeStt::start(SttReply::Json(json!({"text": "dictated"}))).await;
    let tts = FakeTts::start(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"pcm".to_vec()],
        hold_at: 0,
        ..TtsChunks::default()
    }))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_stt_space(
        &mut socket,
        "Space Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(1_000_000, 1_000_000, None)),
    )
    .await;
    add_tts_space(
        &mut socket,
        "Space TTS",
        &tts.base_url,
        "tts-1",
        Some(tts_pricing(15_000_000)),
    )
    .await;

    let (arrived, release) = tts.hold_next();
    let endpoint = format!("{}/api/voice/speech", running.url());
    let first_token = token.clone();
    let first = tokio::spawn(async move {
        let response = http_client()
            .post(&endpoint)
            .bearer_auth(&first_token)
            .json(&json!({"text": "first"}))
            .send()
            .await
            .unwrap();
        response.bytes().await.unwrap()
    });
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the first request reaches the Provider");

    let (status, code, message) = speech_refusal(&running, &token, json!({"text": "second"})).await;
    assert_eq!(status, reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code, "rate_limited");
    assert!(message.contains("already in progress"), "{message}");
    assert_eq!(
        tts.request_count(),
        1,
        "the second call is refused before the Provider"
    );

    // Dictation has its own lock: a transcription in the meantime succeeds.
    let response = post_voice(
        &running,
        Some(&token),
        "",
        Some("audio/webm"),
        b"during-speech".to_vec(),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(stt.request_count(), 1);

    release.notify_one();
    assert_eq!(first.await.unwrap(), Bytes::from_static(b"pcm"));

    // Once the first call has started streaming, the Account may speak again.
    let (status, _, _) = speech(&running, &token, json!({"text": "third"})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(tts.request_count(), 2);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_config_exposes_each_tts_models_speech_api() {
    let (_directory, running, mut socket, token, _owner) = owner_setup().await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_provider(
        &mut socket,
        provider_add(
            "Voice APIs",
            "http://127.0.0.1:9/v1",
            vec![
                declaration("whisper-1", true, None, None),
                declaration("tts-1", true, None, None),
                declaration("sonic-3.6-2026-08-27", true, None, None),
            ],
            None,
            false,
        ),
    )
    .await;
    let config = voice_config(&running, &token).await;
    let transcribe = config["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["model"] == "whisper-1")
        .unwrap();
    assert!(
        transcribe.get("api").is_none(),
        "transcription options carry no synthesis API: {transcribe}"
    );
    let api_of = |name: &str| {
        config["tts"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|model| model["model"] == name)
            .unwrap_or_else(|| panic!("the {name} TTS option is listed"))
            .get("api")
            .cloned()
            .unwrap_or(Value::Null)
    };
    assert_eq!(api_of("tts-1"), "openai");
    assert_eq!(api_of("sonic-3.6-2026-08-27"), "cartesia");
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_config_lists_streaming_only_deepgram_models_and_dictate_uses_them() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    let deepgram_pricing = || ModelPricing {
        realtime: Some(Box::new(RealtimePricing {
            text_input_per_million: 550_000,
            text_output_per_million: 3_300_000,
            audio_input_per_million: 4_500_000,
            audio_output_per_million: 17_700_000,
            cached_text_input_per_million: None,
            image_input_per_million: None,
            cached_image_input_per_million: None,
        })),
        ..ModelPricing::free()
    };
    let deepgram_declaration = |name: &str| ModelDeclaration {
        name: name.to_owned(),
        overrides: ModelOverrides {
            speech: Some(SpeechRole::Transcribe),
            tools: Some(false),
            pricing: Some(deepgram_pricing()),
            ..ModelOverrides::default()
        },
    };
    let (provider, models) = add_provider(
        &mut socket,
        provider_add(
            "Deepgram",
            &stt.base_url,
            vec![
                deepgram_declaration("nova-3"),
                deepgram_declaration("flux-general-en"),
            ],
            None,
            false,
        ),
    )
    .await;

    // The config summary exposes both streaming-only Models with the
    // additive flag, since the dictation socket can use them.
    let config = voice_config(&running, &token).await;
    for name in ["nova-3", "flux-general-en"] {
        let option = config["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|model| model["model"] == name)
            .unwrap_or_else(|| panic!("{name} is listed in the dictation config: {config}"));
        assert_eq!(option["streaming_only"], json!(true), "{option}");
        assert!(option.get("api").is_none(), "{option}");
    }

    // The HTTP transcription endpoint still strictly refuses a
    // streaming-only Model selected by provider/model id.
    let response = post_voice(
        &running,
        Some(&token),
        &format!("?provider={provider}&model={}", models[0]),
        Some("audio/webm"),
        vec![0_u8; 640],
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["code"], json!("invalid_argument"), "{error}");
    assert_eq!(
        stt.requests().len(),
        0,
        "the rejected streaming-only Model posts no HTTP audio"
    );

    // Both Deepgram dialects work through the streaming dictation socket
    // without any HTTP upload.
    for (index, (name, expected)) in [
        ("nova-3", "deepgram nova transcript"),
        ("flux-general-en", "deepgram flux transcript"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut dictate = connect_dictation(&running, &token).await;
        dictate
            .send(start_frame(provider, models[index], None, None, false))
            .await;
        expect_ready(&mut dictate, name, true).await;
        dictate.send_pcm(&dictate_pcm(400)).await;
        dictate.send(VoiceDictateClientFrame::Finish).await;
        let (text, raw_text, polished) = expect_final(&mut dictate).await;
        assert_eq!(text, expected);
        assert_eq!(raw_text, expected);
        assert!(!polished);
        assert!(dictate.next().await.is_none());
    }
    assert_eq!(stt.requests().len(), 0);
    assert_eq!(transcribe_rows(&running, owner).await.len(), 2);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_config_lists_qwen_realtime_candidates_only_with_complete_pricing() {
    let (_directory, running, mut socket, token, _owner) = owner_setup().await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    let realtime_pricing = || ModelPricing {
        realtime: Some(Box::new(RealtimePricing {
            text_input_per_million: 550_000,
            text_output_per_million: 3_300_000,
            audio_input_per_million: 4_500_000,
            audio_output_per_million: 17_700_000,
            cached_text_input_per_million: None,
            image_input_per_million: None,
            cached_image_input_per_million: None,
        })),
        ..ModelPricing::free()
    };
    let (personal_provider, personal_models) = add_provider(
        &mut socket,
        provider_add(
            "Personal Qwen",
            "http://127.0.0.1:9/v1",
            vec![declaration(
                "qwen3.5-omni-flash-realtime",
                false,
                Some(realtime_pricing()),
                None,
            )],
            None,
            true,
        ),
    )
    .await;
    let (space_qwen_provider, space_qwen_models) = add_provider(
        &mut socket,
        provider_add(
            "Space Qwen",
            "http://127.0.0.1:9/v1",
            vec![declaration(
                "qwen3.5-omni-flash-realtime",
                false,
                Some(realtime_pricing()),
                None,
            )],
            None,
            false,
        ),
    )
    .await;
    let (unpriced_provider, unpriced_models) = add_provider(
        &mut socket,
        provider_add(
            "Unpriced Qwen",
            "http://127.0.0.1:9/v1",
            vec![declaration(
                "qwen3.5-omni-flash-realtime",
                false,
                None,
                None,
            )],
            None,
            false,
        ),
    )
    .await;
    let (openai_provider, openai_models) = add_provider(
        &mut socket,
        provider_add(
            "Space OpenAI",
            "http://127.0.0.1:9/v1",
            vec![declaration(
                "gpt-realtime",
                false,
                Some(realtime_pricing()),
                None,
            )],
            None,
            false,
        ),
    )
    .await;

    let config = voice_config(&running, &token).await;
    // Flags stay off in this fixture, so availability is false, but the
    // summary still lists every priced native candidate.
    assert_eq!(config["realtime"]["available"], json!(false));
    assert_eq!(config["realtime"]["auto"], Value::Null);
    let models = config["realtime"]["models"].as_array().unwrap();
    assert_eq!(models.len(), 3, "{config}");
    assert_eq!(models[0]["model_id"], json!(personal_models[0]));
    assert_eq!(models[0]["provider_scope"], json!("personal"));
    assert_eq!(
        models[0]["provider_id"],
        json!(personal_provider),
        "the Personal Qwen candidate leads"
    );
    assert_eq!(models[1]["model_id"], json!(openai_models[0]));
    assert_eq!(
        models[1]["provider_id"],
        json!(openai_provider),
        "OpenAI's default preference still ranks before Qwen within one scope"
    );
    assert_eq!(models[2]["model_id"], json!(space_qwen_models[0]));
    assert_eq!(models[2]["provider_id"], json!(space_qwen_provider));
    assert!(
        !config.to_string().contains(&unpriced_provider.to_string()),
        "a Qwen Model without explicit complete realtime pricing is not a candidate: {config}"
    );
    assert!(
        !config.to_string().contains(&unpriced_models[0].to_string()),
        "{config}"
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_cartesia_metadata_vendor_selects_cartesia_and_inherits_pricing() {
    let (_directory, running, mut socket, token, _owner) = owner_setup().await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: Some("Custom Cartesia".to_owned()),
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "https://api.cartesia.ai".to_owned(),
            api_key: "sk-cartesia".to_owned(),
            declarations: vec![
                ModelDeclaration {
                    name: "sonic-3.6-2026-08-27".to_owned(),
                    overrides: neha::surface::ModelOverrides::default(),
                },
                ModelDeclaration {
                    name: "my-cartesia-voice".to_owned(),
                    overrides: neha::surface::ModelOverrides {
                        speech: Some(SpeechRole::Synthesize),
                        tools: Some(false),
                        ..neha::surface::ModelOverrides::default()
                    },
                },
            ],
            default_model: None,
            thinking: None,
            vendor: None,
            metadata_vendor: Some("cartesia".to_owned()),
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    assert_eq!(added["default_model"], Value::Null);
    let models = added["models"].as_array().unwrap();
    let snapshot = models
        .iter()
        .find(|model| model["name"] == "sonic-3.6-2026-08-27")
        .expect("the snapshot Model is recorded");
    assert_eq!(
        snapshot["pricing"]["tts_per_million_chars"], 65_000_000,
        "the catalog metadata vendor supplies Cartesia pricing"
    );
    let custom = models
        .iter()
        .find(|model| model["name"] == "my-cartesia-voice")
        .expect("the custom voice Model is recorded");
    assert_eq!(custom["tools"], false);
    assert!(custom.get("pricing").is_none());

    let config = voice_config(&running, &token).await;
    for name in ["sonic-3.6-2026-08-27", "my-cartesia-voice"] {
        let option = config["tts"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|model| model["model"] == name)
            .unwrap_or_else(|| panic!("the {name} TTS option is listed"));
        assert_eq!(option["api"], "cartesia", "{option}");
        assert_eq!(option["model"], name);
    }
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn config_lists_synthesis_candidates_apart_from_transcription() {
    let (_directory, running, mut socket, token, _owner) = owner_setup().await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_provider(
        &mut socket,
        provider_add(
            "Space Voice",
            "http://127.0.0.1:9/v1",
            vec![
                declaration("whisper-1", true, None, None),
                declaration("gpt-4o-transcribe", true, None, None),
                declaration("tts-1", true, None, None),
                declaration("tts-1-hd", true, None, Some(false)),
                declaration("gpt-4o-mini-tts", true, None, None),
                declaration("custom-tts", true, None, None),
                declaration("chat-model", true, None, None),
            ],
            None,
            false,
        ),
    )
    .await;
    // Neither an Anthropic Provider nor a disabled one serves speech.
    for (name, protocol, enabled, model) in [
        (
            "Anthropic",
            ProviderProtocol::AnthropicMessages,
            None,
            "tts-1",
        ),
        (
            "Disabled TTS",
            ProviderProtocol::ChatCompletions,
            Some(false),
            "kokoro",
        ),
    ] {
        let (provider, _) = add_provider(
            &mut socket,
            provider_add(
                name,
                "http://127.0.0.1:9/v1",
                vec![declaration(model, true, None, None)],
                None,
                false,
            ),
        )
        .await;
        let _ = command(
            &mut socket,
            Id::new(),
            CommandCall::ProviderEdit(ProviderEdit {
                provider,
                name: None,
                enabled,
                base_url: None,
                protocol: Some(protocol),
                metadata_vendor: None,
                api_key: None,
                add_models: Vec::new(),
                remove_models: Vec::new(),
            }),
        )
        .await;
    }

    let config = voice_config(&running, &token).await;
    let names = |options: &Value| -> Vec<String> {
        options["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|model| model["model"].as_str().unwrap().to_owned())
            .collect()
    };
    // The transcription half is unchanged and never lists a synthesis Model.
    assert_eq!(config["available"], json!(true));
    assert_eq!(
        names(&config),
        ["gpt-4o-transcribe", "whisper-1"],
        "{config}"
    );
    assert_eq!(config["auto"], config["models"][0]);
    // The synthesis half lists only synthesis Models, best first, with the
    // disabled one left out.
    assert_eq!(config["tts"]["available"], json!(true), "{config}");
    assert_eq!(
        names(&config["tts"]),
        ["gpt-4o-mini-tts", "tts-1", "custom-tts"],
        "{config}"
    );
    assert_eq!(config["tts"]["auto"], config["tts"]["models"][0]);
    assert_eq!(config["tts"]["models"][0]["provider_scope"], json!("space"));
    assert_eq!(
        config["tts"]["models"][0]["provider_name"],
        json!("Space Voice")
    );
    assert_eq!(
        config["tts"]["models"][2]["display_name"],
        json!("custom-tts")
    );

    // A Personal synthesis Model outranks the Space ones and stays private.
    let (owner_personal_provider, owner_personal_model) = add_tts_personal(
        &mut socket,
        "Owner TTS",
        "http://127.0.0.1:9/v1",
        "kokoro",
        None,
    )
    .await;
    let (_member, member_token) = add_joined_member(&running, "Member").await;
    let mut member_socket = open_socket(&running, &member_token).await;
    let (member_personal_provider, _member_personal_model) = add_tts_personal(
        &mut member_socket,
        "Member TTS",
        "http://127.0.0.1:9/v1",
        "speech-02-hd",
        None,
    )
    .await;

    let owner_config = voice_config(&running, &token).await;
    assert_eq!(
        names(&owner_config["tts"]),
        ["kokoro", "gpt-4o-mini-tts", "tts-1", "custom-tts"],
        "{owner_config}"
    );
    assert_eq!(
        owner_config["tts"]["models"][0]["provider_scope"],
        json!("personal")
    );
    assert_eq!(
        owner_config["tts"]["auto"],
        owner_config["tts"]["models"][0]
    );
    assert!(
        !owner_config
            .to_string()
            .contains(&member_personal_provider.to_string())
    );
    assert_eq!(names(&owner_config), ["gpt-4o-transcribe", "whisper-1"]);

    let member_config = voice_config(&running, &member_token).await;
    assert_eq!(
        names(&member_config["tts"]),
        ["speech-02-hd", "gpt-4o-mini-tts", "tts-1", "custom-tts"],
        "{member_config}"
    );
    assert!(
        !member_config
            .to_string()
            .contains(&owner_personal_provider.to_string())
    );
    assert!(
        !member_config
            .to_string()
            .contains(&owner_personal_model.to_string())
    );

    // Another User's Personal Model cannot be selected for read-aloud either.
    let (status, _, message) = speech_refusal(
        &running,
        &member_token,
        json!({
            "text": "hello",
            "provider": owner_personal_provider,
            "model": owner_personal_model,
        }),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::BAD_REQUEST);
    assert!(message.contains("not available"), "{message}");

    member_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// ---------------------------------------------------------------------------
// Read-aloud through Deployment-hosted Models
// ---------------------------------------------------------------------------

fn deployment_provider(id: Id, base_url: &str) -> ProviderView {
    serde_json::from_value(json!({
        "id": id,
        "protocol": "chat_completions",
        "base_url": base_url,
        "name": "Hosted Voice",
        "enabled": true,
        "scope": "deployment",
    }))
    .unwrap()
}

fn deployment_tts_model(provider: Id, id: Id) -> ModelView {
    serde_json::from_value(json!({
        "id": id,
        "provider": provider,
        "name": "tts-1",
        "context_limit": 16000,
        "max_output": 4096,
        "reads_images": false,
        "thinks": false,
        "tools": false,
        "speech": "synthesize",
        "scope": "deployment",
        "pricing": {"input": 0, "output": 0, "tts_per_million_chars": 15000000},
        "is_default": false,
        "display_name": "TTS 1"
    }))
    .unwrap()
}

/// Starts a delegated Space whose only speech Model is the Deployment's
/// `tts-1`, served from `tts` under a fixed `credit`.
async fn delegated_tts_space(
    tts_base_url: &str,
    credit: AccountCreditSummary,
) -> (
    tempfile::TempDir,
    Running,
    Socket,
    String,
    Id,
    Arc<FakeDelegated>,
) {
    let catalog_provider_id = Id::new();
    let catalog_model_id = Id::new();
    let stub = Arc::new(FakeDelegated {
        catalog: DeploymentModelCatalog {
            providers: vec![deployment_provider(
                catalog_provider_id,
                "https://hosted.invalid/v1",
            )],
            models: vec![deployment_tts_model(catalog_provider_id, catalog_model_id)],
            default_model_id: None,
            funded: true,
            ever_funded: true,

            web_search: Default::default(),
        },
        runtime: DeploymentModelRuntime {
            provider: deployment_provider(catalog_provider_id, tts_base_url),
            model: deployment_tts_model(catalog_provider_id, catalog_model_id),
            api_key: "sk-hosted-voice".to_owned(),
        },
        credit: std::sync::Mutex::new(Some(credit)),
        debits: std::sync::Mutex::new(Vec::new()),
    });

    let directory = tempfile::tempdir().unwrap();
    let space_id = Id::new();
    let policy =
        DeploymentPolicy::resolve(DeploymentMode::Local, false, None, false, false, Some(1))
            .unwrap();
    let mut options = SpaceOptions::from_env_for_test(test_home(directory.path())).unwrap();
    options.public_url = None;
    options.workers = WorkerPlan::LocalOnly;
    options.proxy = ProxyConfig::local_for_test();
    options.database_plan = Some(DatabasePlan::Sqlite);
    let delegated: Arc<dyn DelegatedModels> = stub.clone();
    options.delegated = Some(DelegatedSpaceOptions {
        authority: Arc::new(TestSessionAuthority),
        directory: Arc::new(TestSpaceDirectory),
        space_id: Some(space_id.to_string()),
        policy,
        cluster_node: None,
        database: None,
        space_id_override: None,
        storage: None,
        shared: None,
        models: Some(delegated),
        deployment_plugins: None,
        deployment_flags: None,
        hosted_compute: None,
    });
    let running = neha_space::test_support::server::start_with_options_for_test(options, 0)
        .await
        .unwrap();
    let (socket, token) = admin(&running, "").await;
    let owner = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account
        .id;
    (directory, running, socket, token, owner, stub)
}

#[tokio::test(flavor = "multi_thread")]
async fn deployment_model_synthesizes_through_its_runtime_and_enforces_credit() {
    let tts = FakeTts::start(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"hosted".to_vec()],
        ..TtsChunks::default()
    }))
    .await;
    let (directory, running, mut socket, token, owner, stub) =
        delegated_tts_space(&tts.base_url, credit_summary(10_000_000, 0, false, false)).await;
    let catalog_model_id = stub.catalog.models[0].id;
    let catalog_provider_id = stub.catalog.providers[0].id;

    let config = voice_config(&running, &token).await;
    assert_eq!(
        config["available"],
        json!(false),
        "no transcription Model is hosted"
    );
    assert_eq!(config["tts"]["available"], json!(true), "{config}");
    assert_eq!(config["tts"]["auto"]["model_id"], json!(catalog_model_id));
    assert_eq!(config["tts"]["auto"]["provider_scope"], json!("deployment"));
    assert_eq!(config["tts"]["models"].as_array().unwrap().len(), 1);

    let (status, headers, bytes) = speech(&running, &token, json!({"text": "Hosted words."})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(bytes.as_ref(), b"hosted".as_slice());
    assert_eq!(
        headers
            .get("x-voice-audio-format")
            .and_then(|value| value.to_str().ok()),
        Some("pcm")
    );
    let requests = tts.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer sk-hosted-voice")
    );
    assert_eq!(requests[0].body["model"], json!("tts-1"));
    let rows = ledger_rows(&running, owner).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.call_kind, UsageCallKind::Speech);
    assert_eq!(row.provider_scope, ProviderScope::Deployment);
    assert_eq!(row.provider_id, catalog_provider_id);
    assert_eq!(row.model_name, "tts-1");
    // "Hosted words." is 13 characters at $15 per million: 13 * 15 = 195.
    assert_eq!(row.cost_micro_usd, 195);
    assert_eq!(row.pricing_status, PricingStatus::Priced);
    assert!(row.deployment_synced);
    {
        let debits = stub.debits.lock().unwrap();
        assert_eq!(debits.len(), 1);
        assert_eq!(debits[0].cost_micro_usd, 195);
        assert_eq!(debits[0].model_id, Some(catalog_model_id));
    }

    // Exhausted credit refuses before any Provider request and writes no row.
    *stub.credit.lock().unwrap() = Some(credit_summary(10_000_000, 10_000_000, false, false));
    let (status, code, _) =
        speech_refusal(&running, &token, json!({"text": "Hosted words."})).await;
    assert_eq!(status, reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code, "quota");
    assert_eq!(tts.request_count(), 1);
    assert_eq!(ledger_rows(&running, owner).await.len(), 1);
    assert_eq!(stub.debits.lock().unwrap().len(), 1);

    // Credit for one call: while Owner's call is in flight, a second Member's
    // independent Account credit is not blocked, whereas Owner's concurrent
    // speech request is refused until the in-flight call settles.
    *stub.credit.lock().unwrap() = Some(credit_summary(195, 0, false, false));
    let (_member, member_token) = add_joined_member(&running, "Member").await;
    tts.set_reply(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"hosted".to_vec()],
        hold_at: 0,
        ..TtsChunks::default()
    }));
    let (arrived, release) = tts.hold_next();
    let endpoint = format!("{}/api/voice/speech", running.url());
    let first_token = token.clone();
    let first = tokio::spawn(async move {
        let response = http_client()
            .post(&endpoint)
            .bearer_auth(&first_token)
            .json(&json!({"text": "Hosted words."}))
            .send()
            .await
            .unwrap();
        response.bytes().await.unwrap()
    });
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the first request reaches the Provider");
    let (owner_busy_status, owner_busy_code, _) =
        speech_refusal(&running, &token, json!({"text": "Hosted words."})).await;
    assert_eq!(owner_busy_status, reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(owner_busy_code, "rate_limited");
    let (member_status, _, member_bytes) =
        speech(&running, &member_token, json!({"text": "Hosted words."})).await;
    assert_eq!(member_status, reqwest::StatusCode::OK);
    assert_eq!(member_bytes.as_ref(), b"hosted".as_slice());
    assert_eq!(tts.request_count(), 3);
    release.notify_one();
    assert_eq!(first.await.unwrap(), Bytes::from_static(b"hosted"));

    // ...and once the call finished the same credit admits the next one,
    // which proves the reservation and lock were released.
    tts.set_reply(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"hosted".to_vec(), b"-rest".to_vec()],
        hold_at: 1,
        ..TtsChunks::default()
    }));
    let (arrived, _release) = tts.hold_next();
    let mut response = http_client()
        .post(format!("{}/api/voice/speech", running.url()))
        .bearer_auth(&token)
        .json(&json!({"text": "Hosted words."}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the Provider sends its first chunk and holds the rest");
    let first_chunk = response.chunk().await.unwrap().unwrap();
    assert_eq!(first_chunk.as_ref(), b"hosted".as_slice());
    assert_eq!(
        ledger_rows(&running, owner).await.len(),
        3,
        "the row is written before any audio"
    );
    // The listener disconnects mid-stream: the upstream stream is cancelled,
    // the ledger row stays, and the lock and reservation are already free.
    drop(response);
    tokio::time::timeout(Duration::from_secs(5), tts.cancelled_notify.notified())
        .await
        .expect("dropping the client response cancels the upstream read");
    assert!(tts.cancelled.load(Ordering::SeqCst));
    tts.set_reply(TtsReply::Chunks(TtsChunks {
        chunks: vec![b"after".to_vec()],
        ..TtsChunks::default()
    }));
    let (status, _, bytes) = speech(&running, &token, json!({"text": "Hosted words."})).await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(bytes.as_ref(), b"after".as_slice());
    let rows = ledger_rows(&running, owner).await;
    assert_eq!(rows.len(), 4, "the disconnected call kept its row");
    assert_eq!(stub.debits.lock().unwrap().len(), 5);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn bot_audio_transcribe_supports_timestamps_billing_and_plain_fallback() {
    let (directory, running, mut socket, owner_token, owner) = owner_setup().await;
    let unauth = http_client()
        .post(format!("{}/api/bot/audio/transcribe", running.url()))
        .header(reqwest::header::CONTENT_TYPE, "audio/mpeg")
        .body(b"audio".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    let stt = FakeStt::start(SttReply::Json(json!({
        "text": "Section one. Listen carefully.",
        "language": "en",
        "duration": 3.5,
        "segments": [
            {"start": 0.0, "end": 1.2, "text": " Section one. "},
            {"start": 1.2, "end": 3.5, "text": "Listen carefully."}
        ]
    })))
    .await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;
    add_stt_space(
        &mut socket,
        "Space Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(60_000))),
    )
    .await;

    let (bot_id, chat_id, _computer) = super::create_bot(&mut socket).await;
    let run_id = running.queue_run_for_test(bot_id, chat_id, owner);
    let bot_token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot: bot_id,
        chat: chat_id,
        run: run_id,
        acting: owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });

    // User /api/voice/transcribe keeps its exact 2-field response by default,
    // and returns extended metadata when details=1&timestamps=1 is requested.
    let user_plain = http_client()
        .post(format!("{}/api/voice/transcribe", running.url()))
        .bearer_auth(&owner_token)
        .header(reqwest::header::CONTENT_TYPE, "audio/mpeg")
        .body(b"fake-mp3-bytes".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(user_plain.status(), reqwest::StatusCode::OK);
    let plain_body: Value = user_plain.json().await.unwrap();
    assert_eq!(
        plain_body,
        json!({
            "raw_text": "Section one. Listen carefully.",
            "text": "Section one. Listen carefully."
        })
    );

    let user_detailed = http_client()
        .post(format!(
            "{}/api/voice/transcribe?details=1&timestamps=1",
            running.url()
        ))
        .bearer_auth(&owner_token)
        .header(reqwest::header::CONTENT_TYPE, "audio/mpeg")
        .body(b"fake-mp3-bytes".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(user_detailed.status(), reqwest::StatusCode::OK);
    let detailed_body: Value = user_detailed.json().await.unwrap();
    assert_eq!(detailed_body["model"], json!("whisper-1"));
    assert_eq!(detailed_body["segments"].as_array().map(Vec::len), Some(2));

    let response = http_client()
        .post(format!(
            "{}/api/bot/audio/transcribe?timestamps=1&language=en",
            running.url()
        ))
        .bearer_auth(&bot_token)
        .header(reqwest::header::CONTENT_TYPE, "audio/mpeg")
        .body(b"fake-mp3-bytes".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["text"], json!("Section one. Listen carefully."));
    assert_eq!(body["model"], json!("whisper-1"));
    assert_eq!(body["provider"], json!("Space Voice"));
    assert_eq!(body["language"], json!("en"));
    assert_eq!(body["duration_ms"], json!(3500));
    assert_eq!(
        body["segments"],
        json!([
            {"start_ms": 0, "end_ms": 1200, "text": "Section one."},
            {"start_ms": 1200, "end_ms": 3500, "text": "Listen carefully."}
        ])
    );

    let rows = ledger_rows(&running, owner).await;
    let bot_rows: Vec<_> = rows
        .iter()
        .filter(|row| {
            row.call_kind == UsageCallKind::Transcribe
                && row.bot_id == Some(bot_id)
                && row.run_id == Some(run_id)
        })
        .collect();
    assert_eq!(bot_rows.len(), 1, "{rows:?}");

    // Oversized body (>25 MiB) is rejected before invoking any Provider.
    let too_big = http_client()
        .post(format!("{}/api/bot/audio/transcribe", running.url()))
        .bearer_auth(&bot_token)
        .header(reqwest::header::CONTENT_TYPE, "audio/mpeg")
        .body(vec![0u8; 25 * 1024 * 1024 + 1])
        .send()
        .await
        .unwrap();
    assert_eq!(too_big.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);

    // When a Provider rejects verbose_json with 400, bot_transcribe retries
    // plain transcription once and returns empty segments with the text.
    let fallback_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls = Arc::clone(&fallback_calls);
    let fallback_app = axum::Router::new().route(
        "/v1/audio/transcriptions",
        axum::routing::post(move |body: axum::body::Bytes| {
            let calls = Arc::clone(&calls);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                let text = String::from_utf8_lossy(&body);
                if text.contains("verbose_json") {
                    (
                        axum::http::StatusCode::BAD_REQUEST,
                        axum::Json(json!({"error": {"message": "verbose_json not supported"}})),
                    )
                        .into_response()
                } else {
                    (
                        axum::http::StatusCode::OK,
                        axum::Json(json!({"text": "Fallback plain text"})),
                    )
                        .into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fallback_addr = listener.local_addr().unwrap();
    let fallback_task = tokio::spawn(async move {
        let _ = axum::serve(listener, fallback_app).await;
    });
    add_stt_space(
        &mut socket,
        "Plain Voice",
        &format!("http://{fallback_addr}/v1"),
        "gpt-transcribe-plain",
        None,
    )
    .await;

    let response = http_client()
        .post(format!(
            "{}/api/bot/audio/transcribe?timestamps=1&model_name=gpt-transcribe-plain",
            running.url()
        ))
        .bearer_auth(&bot_token)
        .header(reqwest::header::CONTENT_TYPE, "audio/mpeg")
        .body(b"fake-mp3-bytes".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["text"], json!("Fallback plain text"));
    assert_eq!(body["segments"], json!([]));
    assert_eq!(fallback_calls.load(Ordering::SeqCst), 2);

    // Revoking the acting User's Group membership mid-Run rejects transcription.
    let (member_id, _member_token) = add_joined_member(&running, "Bob").await;
    let created_group = command(
        &mut socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            name: "Revoke Test".to_owned(),
            description: None,
            users: vec![member_id],
            bots: vec![bot_id],
            public: false,
        }),
    )
    .await;
    let group_id: Id = serde_json::from_value(created_group["group"].clone()).unwrap();
    let group_run = running.queue_run_for_test(bot_id, group_id, member_id);
    let group_bot_token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot: bot_id,
        chat: group_id,
        run: group_run,
        acting: member_id,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });
    let _ = command(
        &mut socket,
        Id::new(),
        CommandCall::GroupMemberRemove {
            group: group_id,
            member: neha::record::GroupMemberRef::User { id: member_id },
        },
    )
    .await;
    let refused = http_client()
        .post(format!("{}/api/bot/audio/transcribe", running.url()))
        .bearer_auth(&group_bot_token)
        .header(reqwest::header::CONTENT_TYPE, "audio/mpeg")
        .body(b"fake-mp3-bytes".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::UNAUTHORIZED);

    fallback_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_timestamp_transcription_prefers_whisper_and_falls_back_across_candidates() {
    let (directory, running, mut socket, _owner_token, owner) = owner_setup().await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;

    // A plain-only gpt-4o-transcribe model (higher default priority than
    // whisper-1) rejects verbose_json with 400; whisper-1 returns segments.
    let calls = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let recorded = Arc::clone(&calls);
    let app = axum::Router::new().route(
        "/v1/audio/transcriptions",
        axum::routing::post(move |body: axum::body::Bytes| {
            let recorded = Arc::clone(&recorded);
            async move {
                let text = String::from_utf8_lossy(&body);
                let model = if text.contains("\r\n\r\nwhisper-1\r\n") {
                    "whisper-1"
                } else if text.contains("\r\n\r\ngpt-4o-transcribe\r\n") {
                    "gpt-4o-transcribe"
                } else {
                    "unknown"
                };
                recorded.lock().unwrap().push(model.to_owned());
                if model == "gpt-4o-transcribe" && text.contains("verbose_json") {
                    (
                        axum::http::StatusCode::BAD_REQUEST,
                        axum::Json(json!({"error": {"message": "verbose_json not supported"}})),
                    )
                        .into_response()
                } else if model == "whisper-1" {
                    (
                        axum::http::StatusCode::OK,
                        axum::Json(json!({
                            "text": "Hello class.",
                            "language": "en",
                            "duration": 2.0,
                            "segments": [
                                {"start": 0.0, "end": 2.0, "text": "Hello class."}
                            ]
                        })),
                    )
                        .into_response()
                } else {
                    (
                        axum::http::StatusCode::OK,
                        axum::Json(json!({"text": "Plain text only"})),
                    )
                        .into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base_url = format!("http://{addr}/v1");

    add_stt_space(&mut socket, "Voice A", &base_url, "gpt-4o-transcribe", None).await;
    add_stt_space(&mut socket, "Voice B", &base_url, "whisper-1", None).await;

    let (bot_id, chat_id, _computer) = super::create_bot(&mut socket).await;
    let run_id = running.queue_run_for_test(bot_id, chat_id, owner);
    let bot_token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot: bot_id,
        chat: chat_id,
        run: run_id,
        acting: owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });

    // Auto with timestamps=1 picks whisper-1 immediately without failing on gpt-4o-transcribe.
    let response = http_client()
        .post(format!(
            "{}/api/bot/audio/transcribe?timestamps=1",
            running.url()
        ))
        .bearer_auth(&bot_token)
        .header(reqwest::header::CONTENT_TYPE, "audio/mpeg")
        .body(b"fake-mp3-bytes".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["model"], json!("whisper-1"));
    assert_eq!(
        body["segments"],
        json!([{"start_ms": 0, "end_ms": 2000, "text": "Hello class."}])
    );
    assert_eq!(*calls.lock().unwrap(), vec!["whisper-1".to_owned()]);

    task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(directory);
}

// ---------------------------------------------------------------------------
// Streaming dictation: real `/api/voice/dictate` WebSocket
// ---------------------------------------------------------------------------

/// A tone of 16 kHz 16-bit mono PCM, `milliseconds` long.
fn dictate_pcm(milliseconds: usize) -> Vec<u8> {
    (0..milliseconds * 32)
        .map(|index| (index % 251) as u8)
        .collect()
}

/// One streaming-dictation socket, read frame by frame.
struct Dictate {
    socket: Socket,
}

impl Dictate {
    async fn send(&mut self, frame: VoiceDictateClientFrame) {
        self.socket
            .send(ClientMessage::Text(
                serde_json::to_string(&frame).unwrap().into(),
            ))
            .await
            .unwrap();
    }

    async fn send_pcm(&mut self, pcm: &[u8]) {
        for chunk in pcm.chunks(640) {
            self.socket
                .send(ClientMessage::Binary(chunk.to_vec().into()))
                .await
                .unwrap();
        }
    }

    async fn next(&mut self) -> Option<VoiceDictateServerFrame> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            match tokio::time::timeout_at(deadline, self.socket.next()).await {
                Err(_) => panic!("the dictation socket went quiet"),
                Ok(None) => return None,
                Ok(Some(Err(error))) => panic!("the dictation socket failed: {error}"),
                Ok(Some(Ok(ClientMessage::Text(text)))) => {
                    return Some(serde_json::from_str(text.as_str()).unwrap());
                }
                Ok(Some(Ok(ClientMessage::Close(_)))) => return None,
                Ok(Some(Ok(_))) => {}
            }
        }
    }
}

fn dictation_request(running: &Running, token: &str) -> ClientRequest {
    let mut request = format!("ws://{}/api/voice/dictate", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    request
}

async fn connect_dictation(running: &Running, token: &str) -> Dictate {
    let (socket, _) = tokio_tungstenite::connect_async(dictation_request(running, token))
        .await
        .unwrap();
    Dictate {
        socket: Socket::from_stream(socket),
    }
}

fn start_frame(
    provider: Id,
    model: Id,
    language: Option<&str>,
    chat: Option<Id>,
    polish: bool,
) -> VoiceDictateClientFrame {
    VoiceDictateClientFrame::Start {
        stt_provider: Some(provider),
        stt_model: Some(model),
        language: language.map(str::to_owned),
        chat,
        polish,
    }
}

async fn expect_ready(dictate: &mut Dictate, model: &str, streaming: bool) {
    match dictate.next().await.expect("a Ready frame") {
        VoiceDictateServerFrame::Ready {
            stt,
            streaming: live,
        } => {
            assert_eq!(stt.as_deref(), Some(model));
            assert_eq!(live, streaming);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

async fn expect_final(dictate: &mut Dictate) -> (String, String, bool) {
    match dictate.next().await.expect("a Final frame") {
        VoiceDictateServerFrame::Final {
            text,
            raw_text,
            polished,
        } => (text, raw_text, polished),
        other => panic!("expected Final, got {other:?}"),
    }
}

async fn expect_error(dictate: &mut Dictate) -> (String, String, bool) {
    match dictate.next().await.expect("an Error frame") {
        VoiceDictateServerFrame::Error {
            code,
            message,
            recoverable,
        } => (code, message, recoverable),
        other => panic!("expected Error, got {other:?}"),
    }
}

async fn transcribe_rows(running: &Running, owner: Id) -> Vec<UsageRecordRow> {
    ledger_rows(running, owner)
        .await
        .into_iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect()
}

fn stt_json(text: &str) -> SttReply {
    SttReply::Json(json!({
        "text": text,
        "usage": {"input_tokens": 10, "output_tokens": 5}
    }))
}

#[tokio::test(flavor = "multi_thread")]
async fn audio_sent_before_the_realtime_session_opens_is_buffered_and_forwarded() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    stt.set_realtime("buffered partial", "buffered final");
    let (arrived, release) = stt.hold_realtime();
    let (provider, model) = add_stt_space(
        &mut socket,
        "Buffered Live Voice",
        &stt.base_url,
        "gpt-4o-transcribe",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    // Ready arrives while the upstream handshake is still held.
    expect_ready(&mut dictate, "gpt-4o-transcribe", true).await;
    arrived.notified().await;
    // A silent frame is not forwarded, whether it arrives before or after
    // the live session opens.
    dictate
        .socket
        .send(ClientMessage::Binary(vec![0_u8; 640].into()))
        .await
        .unwrap();
    dictate.send_pcm(&dictate_pcm(400)).await;
    release.notify_one();
    match dictate.next().await.expect("a Partial frame") {
        VoiceDictateServerFrame::Partial { text } => assert_eq!(text, "buffered partial"),
        other => panic!("expected Partial, got {other:?}"),
    }
    dictate.send(VoiceDictateClientFrame::Finish).await;
    let (text, raw_text, polished) = expect_final(&mut dictate).await;
    assert_eq!(text, "buffered final");
    assert_eq!(raw_text, "buffered final");
    assert!(!polished);
    assert!(dictate.next().await.is_none());
    assert!(stt.realtime_appends() >= 1);
    let forwarded_bytes = stt.realtime_audio_bytes();
    assert!(
        (400 * 48 - 4..=400 * 48).contains(&forwarded_bytes),
        "the silent 20 ms frame was not forwarded to the live session: {forwarded_bytes}"
    );
    assert_eq!(stt.realtime_commits(), 1);
    assert_eq!(transcribe_rows(&running, owner).await.len(), 1);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn dictation_requires_authentication() {
    let (_directory, running, _socket, _token, _owner) = owner_setup().await;
    let request = format!("ws://{}/api/voice/dictate", running.addr)
        .into_client_request()
        .unwrap();
    match tokio_tungstenite::connect_async(request).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(refusal)) => {
            assert_eq!(refusal.status().as_u16(), 401);
        }
        Err(error) => panic!("unexpected handshake failure: {error}"),
        Ok(_) => panic!("a dictation socket without a sign-in must be refused"),
    }
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_dictation_sends_partials_final_and_one_ledger_row() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    stt.set_realtime("hello wor", "hello world");
    let (provider, model) = add_stt_space(
        &mut socket,
        "Stream Voice",
        &stt.base_url,
        "gpt-4o-transcribe",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, Some("en"), None, false))
        .await;
    expect_ready(&mut dictate, "gpt-4o-transcribe", true).await;
    dictate.send_pcm(&dictate_pcm(400)).await;
    match dictate.next().await.expect("a Partial frame") {
        VoiceDictateServerFrame::Partial { text } => assert_eq!(text, "hello wor"),
        other => panic!("expected Partial, got {other:?}"),
    }
    dictate.send(VoiceDictateClientFrame::Finish).await;
    let (text, raw_text, polished) = expect_final(&mut dictate).await;
    assert_eq!(text, "hello world");
    assert_eq!(raw_text, "hello world");
    assert!(!polished);
    assert!(
        dictate.next().await.is_none(),
        "the socket closes after Final"
    );

    let rows = transcribe_rows(&running, owner).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].model_name, "gpt-4o-transcribe");
    assert_eq!(stt.realtime_sessions(), 1);
    assert_eq!(stt.realtime_commits(), 1);
    assert!(stt.realtime_appends() >= 1);
    assert_eq!(stt.request_count(), 0, "live dictation does not post WAV");

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_dictation_keeps_early_final_segments_before_finish() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    stt.set_realtime("first partial", "closing words");
    stt.set_realtime_early_finals(&["first segment", "second segment"]);
    let (provider, model) = add_stt_space(
        &mut socket,
        "Early Final Voice",
        &stt.base_url,
        "gpt-4o-transcribe",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut dictate, "gpt-4o-transcribe", true).await;
    dictate.send_pcm(&dictate_pcm(400)).await;
    // Read the previews until both early segments are finalized and shown.
    let mut previews = Vec::new();
    loop {
        match dictate.next().await.expect("a preview before Finish") {
            VoiceDictateServerFrame::Partial { text } => {
                previews.push(text.clone());
                if text == "first segment second segment" {
                    break;
                }
            }
            other => panic!("expected a partial preview, got {other:?}"),
        }
    }
    assert!(
        previews.iter().any(|text| text == "first partial"),
        "the provider partial is still previewed: {previews:?}"
    );
    assert!(
        previews.iter().any(|text| text == "first segment"),
        "the first early final updates the preview: {previews:?}"
    );

    dictate.send(VoiceDictateClientFrame::Finish).await;
    let (text, raw_text, polished) = expect_final(&mut dictate).await;
    assert_eq!(text, "first segment second segment closing words");
    assert_eq!(raw_text, "first segment second segment closing words");
    assert!(!polished);
    assert!(dictate.next().await.is_none());

    let rows = transcribe_rows(&running, owner).await;
    assert_eq!(
        rows.len(),
        1,
        "one dictation writes one ledger row: {rows:?}"
    );
    assert_eq!(stt.request_count(), 0, "live dictation posts no WAV");
    assert_eq!(stt.realtime_commits(), 1);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_only_dictation_returns_early_finals_when_closing_turn_fails() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    stt.set_realtime("", "closing turn");
    stt.set_realtime_early_finals(&["first part"]);
    stt.fail_realtime_final();
    let (provider, model) = add_stt_space(
        &mut socket,
        "Flux Voice",
        &stt.base_url,
        "flux-general-en",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut dictate, "flux-general-en", true).await;
    dictate.send_pcm(&dictate_pcm(400)).await;
    loop {
        match dictate.next().await.expect("the early segment preview") {
            VoiceDictateServerFrame::Partial { text } if text == "first part" => break,
            VoiceDictateServerFrame::Partial { .. } => {}
            other => panic!("expected the early preview, got {other:?}"),
        }
    }
    dictate.send(VoiceDictateClientFrame::Finish).await;
    let (text, raw_text, polished) = expect_final(&mut dictate).await;
    assert_eq!(text, "first part");
    assert_eq!(raw_text, "first part");
    assert!(!polished);
    assert!(dictate.next().await.is_none());
    assert_eq!(
        stt.request_count(),
        0,
        "a streaming-only Model has no HTTP fallback to retry"
    );
    let rows = transcribe_rows(&running, owner).await;
    assert_eq!(rows.len(), 1, "the finalized segments are billed: {rows:?}");

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_only_dictation_fails_immediately_when_live_session_drops() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    stt.set_realtime("", "not reached");
    stt.fail_realtime_mid();
    let (provider, model) = add_stt_space(
        &mut socket,
        "Nova Voice",
        &stt.base_url,
        "nova-3",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut dictate, "nova-3", true).await;
    // Send a single 20 ms (640-byte) PCM frame: `fail_mid` drops the live
    // session on the first audio frame, so sending a multi-frame burst would
    // race the server's immediate error+close with trailing client writes.
    dictate.send_pcm(&dictate_pcm(20)).await;
    // No Finish is sent: the disconnect during Recording itself reports the
    // recoverable error instead of letting the listener record for 130 s.
    let (code, message, recoverable) = expect_error(&mut dictate).await;
    assert_eq!(code, "unavailable");
    assert!(!message.is_empty());
    assert!(
        recoverable,
        "the client may retry instead of recording with a dead session"
    );
    assert!(dictate.next().await.is_none());
    assert_eq!(stt.request_count(), 0, "no HTTP upload is available");
    assert!(
        transcribe_rows(&running, owner).await.is_empty(),
        "a failed live session with no words writes no ledger row"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_only_dictation_reports_a_drop_after_early_finals_during_recording() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    stt.set_realtime("", "not reached");
    stt.set_realtime_early_finals(&["first part"]);
    stt.fail_realtime_mid();
    let (provider, model) = add_stt_space(
        &mut socket,
        "Flux Voice",
        &stt.base_url,
        "flux-general-en",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut dictate, "flux-general-en", true).await;
    // Send a single 20 ms (640-byte) PCM frame so no trailing binary frames
    // race the server's immediate error+close after the early final + drop.
    dictate.send_pcm(&dictate_pcm(20)).await;
    loop {
        match dictate.next().await.expect("the early segment preview") {
            VoiceDictateServerFrame::Partial { text } if text == "first part" => break,
            VoiceDictateServerFrame::Partial { .. } => {}
            other => panic!("expected the early preview, got {other:?}"),
        }
    }
    // No Finish is sent: the drop while still Recording reports a recoverable
    // error instead of silently finalizing the early prefix.
    let (code, message, recoverable) = expect_error(&mut dictate).await;
    assert_eq!(code, "unavailable");
    assert!(!message.is_empty());
    assert!(
        recoverable,
        "the client may retry instead of receiving only the early prefix"
    );
    assert!(dictate.next().await.is_none());
    assert_eq!(stt.request_count(), 0, "no HTTP upload is available");
    assert!(
        transcribe_rows(&running, owner).await.is_empty(),
        "the failed Recording writes no ledger row"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn http_only_dictation_readies_without_streaming_and_finishes_over_wav() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("whisper words")).await;
    let (provider, model) = add_stt_space(
        &mut socket,
        "Plain Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, Some("en"), None, false))
        .await;
    expect_ready(&mut dictate, "whisper-1", false).await;
    dictate.send_pcm(&dictate_pcm(400)).await;
    dictate.send(VoiceDictateClientFrame::Finish).await;
    let (text, raw_text, polished) = expect_final(&mut dictate).await;
    assert_eq!(text, "whisper words");
    assert_eq!(raw_text, "whisper words");
    assert!(!polished);
    assert!(dictate.next().await.is_none());

    let rows = transcribe_rows(&running, owner).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].model_name, "whisper-1");
    assert_eq!(rows[0].usage.uncached_input, 10);
    assert_eq!(stt.request_count(), 1);
    assert_eq!(stt.realtime_sessions(), 0);
    let request = stt.requests().pop().unwrap();
    assert_eq!(
        multipart_field(&request.body, "model").as_deref(),
        Some("whisper-1")
    );
    assert_eq!(
        multipart_field(&request.body, "language").as_deref(),
        Some("en")
    );
    assert!(
        request.body.windows(9).any(|window| window == b"audio/wav"),
        "the fallback posts a WAV recording"
    );
    assert!(
        request.body.windows(4).any(|window| window == b"RIFF"),
        "the uploaded WAV starts with its RIFF header"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_realtime_dictation_falls_back_to_http_with_one_row() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("fallback words")).await;
    stt.refuse_realtime();
    let (provider, model) = add_stt_space(
        &mut socket,
        "Refused Live Voice",
        &stt.base_url,
        "gpt-4o-transcribe",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut dictate, "gpt-4o-transcribe", true).await;
    stt.wait_realtime_attempt().await;
    dictate.send_pcm(&dictate_pcm(400)).await;
    dictate.send(VoiceDictateClientFrame::Finish).await;
    let (text, raw_text, polished) = expect_final(&mut dictate).await;
    assert_eq!(text, "fallback words");
    assert_eq!(raw_text, "fallback words");
    assert!(!polished);
    assert!(dictate.next().await.is_none());

    let rows = transcribe_rows(&running, owner).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].model_name, "gpt-4o-transcribe");
    assert_eq!(stt.request_count(), 1);
    assert_eq!(stt.realtime_attempts(), 1);
    assert_eq!(stt.realtime_sessions(), 0);
    assert_eq!(stt.realtime_commits(), 0);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn mid_stream_realtime_failure_falls_back_without_a_second_row() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("fallback after failure")).await;
    stt.set_realtime("partial words", "not reached");
    stt.fail_realtime_mid();
    let (provider, model) = add_stt_space(
        &mut socket,
        "Failing Live Voice",
        &stt.base_url,
        "gpt-4o-transcribe",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut dictate, "gpt-4o-transcribe", true).await;
    dictate.send_pcm(&dictate_pcm(400)).await;
    match dictate.next().await.expect("the early partial") {
        VoiceDictateServerFrame::Partial { text } => assert_eq!(text, "partial words"),
        other => panic!("expected Partial, got {other:?}"),
    }
    dictate.send(VoiceDictateClientFrame::Finish).await;
    let (text, raw_text, polished) = expect_final(&mut dictate).await;
    assert_eq!(text, "fallback after failure");
    assert_eq!(raw_text, "fallback after failure");
    assert!(!polished);
    assert!(dictate.next().await.is_none());

    let rows = transcribe_rows(&running, owner).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].model_name, "gpt-4o-transcribe");
    assert_eq!(stt.request_count(), 1);
    assert_eq!(stt.realtime_sessions(), 1);
    assert_eq!(stt.realtime_commits(), 0);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_and_silent_dictations_are_empty_without_a_ledger_row() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("should not run")).await;
    let (provider, model) = add_stt_space(
        &mut socket,
        "Silent Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut empty = connect_dictation(&running, &token).await;
    empty
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut empty, "whisper-1", false).await;
    empty.send(VoiceDictateClientFrame::Finish).await;
    assert!(matches!(
        empty.next().await.expect("Empty frame"),
        VoiceDictateServerFrame::Empty
    ));
    assert!(empty.next().await.is_none());

    let mut silent = connect_dictation(&running, &token).await;
    silent
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut silent, "whisper-1", false).await;
    silent.send_pcm(&vec![0_u8; 400 * 32]).await;
    silent.send(VoiceDictateClientFrame::Finish).await;
    assert!(matches!(
        silent.next().await.expect("Empty frame"),
        VoiceDictateServerFrame::Empty
    ));
    assert!(silent.next().await.is_none());

    assert_eq!(stt.request_count(), 0);
    assert_eq!(stt.realtime_sessions(), 0);
    assert!(transcribe_rows(&running, owner).await.is_empty());

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_drops_the_dictation_without_finalizing_or_billing() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    stt.set_realtime("partial words", "final words");
    let (provider, model) = add_stt_space(
        &mut socket,
        "Cancel Voice",
        &stt.base_url,
        "gpt-4o-transcribe",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut dictate, "gpt-4o-transcribe", true).await;
    dictate.send_pcm(&dictate_pcm(400)).await;
    match dictate.next().await.expect("a Partial frame") {
        VoiceDictateServerFrame::Partial { text } => assert_eq!(text, "partial words"),
        other => panic!("expected Partial, got {other:?}"),
    }
    dictate.send(VoiceDictateClientFrame::Cancel).await;
    assert!(
        dictate.next().await.is_none(),
        "the socket closes on Cancel"
    );
    assert_eq!(stt.realtime_commits(), 0);
    assert_eq!(stt.request_count(), 0);
    assert!(transcribe_rows(&running, owner).await.is_empty());

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_dictation_while_one_is_in_flight_is_rate_limited() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    let (provider, model) = add_stt_space(
        &mut socket,
        "Busy Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut first = connect_dictation(&running, &token).await;
    first
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut first, "whisper-1", false).await;

    let mut second = connect_dictation(&running, &token).await;
    second
        .send(start_frame(provider, model, None, None, false))
        .await;
    let (code, message, recoverable) = expect_error(&mut second).await;
    assert_eq!(code, "rate_limited");
    assert!(!message.is_empty());
    assert!(recoverable);
    assert!(second.next().await.is_none());

    first.send(VoiceDictateClientFrame::Cancel).await;
    assert!(first.next().await.is_none());
    assert_eq!(stt.request_count(), 0);
    assert!(transcribe_rows(&running, owner).await.is_empty());

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn dictation_validates_models_language_and_chat() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("no chat words")).await;
    let (provider, model) = add_stt_space(
        &mut socket,
        "Validated Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    // A provider without its model is refused before any provider call.
    let mut mismatch = connect_dictation(&running, &token).await;
    mismatch
        .send(VoiceDictateClientFrame::Start {
            stt_provider: Some(provider),
            stt_model: None,
            language: None,
            chat: None,
            polish: false,
        })
        .await;
    let (code, _, recoverable) = expect_error(&mut mismatch).await;
    assert_eq!(code, "invalid_argument");
    assert!(!recoverable);
    assert!(mismatch.next().await.is_none());

    // An invalid language shape is refused before admission.
    let mut bad_language = connect_dictation(&running, &token).await;
    bad_language
        .send(VoiceDictateClientFrame::Start {
            stt_provider: None,
            stt_model: None,
            language: Some("zh CN!".to_owned()),
            chat: None,
            polish: false,
        })
        .await;
    let (code, _, recoverable) = expect_error(&mut bad_language).await;
    assert_eq!(code, "invalid_argument");
    assert!(
        !recoverable,
        "a real language error is not POST-recoverable"
    );
    assert!(bad_language.next().await.is_none());

    // An unknown Model id is refused as unavailable.
    let mut unknown = connect_dictation(&running, &token).await;
    unknown
        .send(VoiceDictateClientFrame::Start {
            stt_provider: Some(Id::new()),
            stt_model: Some(Id::new()),
            language: None,
            chat: None,
            polish: false,
        })
        .await;
    let (code, _, recoverable) = expect_error(&mut unknown).await;
    assert_eq!(code, "invalid_argument");
    assert!(!recoverable, "an unavailable Model is not POST-recoverable");
    assert!(unknown.next().await.is_none());

    // An unreadable Chat degrades to no hotword prompt, not a refusal.
    let mut unreadable_chat = connect_dictation(&running, &token).await;
    unreadable_chat
        .send(start_frame(provider, model, None, Some(Id::new()), false))
        .await;
    expect_ready(&mut unreadable_chat, "whisper-1", false).await;
    unreadable_chat.send_pcm(&dictate_pcm(400)).await;
    unreadable_chat.send(VoiceDictateClientFrame::Finish).await;
    let (text, _, _) = expect_final(&mut unreadable_chat).await;
    assert_eq!(text, "no chat words");
    assert!(unreadable_chat.next().await.is_none());
    let request = stt.requests().pop().unwrap();
    assert!(
        multipart_field(&request.body, "prompt").is_none(),
        "an unreadable Chat must not leak context"
    );
    assert_eq!(transcribe_rows(&running, owner).await.len(), 1);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn finish_http_provider_failure_is_not_client_recoverable() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    let (provider, model) = add_stt_space(
        &mut socket,
        "Failing HTTP Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;
    stt.set_reply(SttReply::Status(500, "upstream failed".to_owned()));

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut dictate, "whisper-1", false).await;
    dictate.send_pcm(&dictate_pcm(400)).await;
    dictate.send(VoiceDictateClientFrame::Finish).await;
    let (code, message, recoverable) = expect_error(&mut dictate).await;
    assert_eq!(code, "unavailable");
    assert!(!message.is_empty());
    assert!(
        !recoverable,
        "a failed finalize must not invite a second POST of the same recording"
    );
    assert!(dictate.next().await.is_none());
    assert_eq!(stt.request_count(), 1, "the Provider was called once");
    assert!(transcribe_rows(&running, owner).await.is_empty());

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_finalize_provider_failure_is_not_client_recoverable() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    stt.set_realtime("live partial", "not reached");
    stt.fail_realtime_final();
    stt.set_reply(SttReply::Status(500, "fallback failed".to_owned()));
    let (provider, model) = add_stt_space(
        &mut socket,
        "Failing Live Voice",
        &stt.base_url,
        "gpt-4o-transcribe",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut dictate, "gpt-4o-transcribe", true).await;
    dictate.send_pcm(&dictate_pcm(400)).await;
    match dictate.next().await.expect("a Partial frame") {
        VoiceDictateServerFrame::Partial { text } => assert_eq!(text, "live partial"),
        other => panic!("expected Partial, got {other:?}"),
    }
    dictate.send(VoiceDictateClientFrame::Finish).await;
    let (code, message, recoverable) = expect_error(&mut dictate).await;
    assert_eq!(code, "unavailable");
    assert!(!message.is_empty());
    assert!(
        !recoverable,
        "a failed live finalize and HTTP fallback must not invite another POST"
    );
    assert!(dictate.next().await.is_none());
    assert_eq!(stt.realtime_commits(), 1);
    assert_eq!(
        stt.request_count(),
        1,
        "only the server's fallback POST ran"
    );
    assert!(transcribe_rows(&running, owner).await.is_empty());

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn start_admission_quota_refusal_stays_client_recoverable() {
    let (_directory, running, mut socket, _owner_token, _owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    let (provider, model) = add_stt_space(
        &mut socket,
        "Quota Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;
    let (_member, member_token) = add_joined_member(&running, "Member").await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;

    let mut dictate = connect_dictation(&running, &member_token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    let (code, message, recoverable) = expect_error(&mut dictate).await;
    assert_eq!(code, "quota");
    assert!(!message.is_empty());
    assert!(
        recoverable,
        "a Start quota refusal before transcription may fall back to POST"
    );
    assert!(dictate.next().await.is_none());
    assert_eq!(stt.request_count(), 0);
    assert!(transcribe_rows(&running, _member).await.is_empty());

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn dictation_uses_chat_hotwords_and_polishes_final_text() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("raw text")).await;
    let chat = FakeChat::start(ChatReply::Sse("Tidied text.".to_owned())).await;
    add_chat_default(&mut socket, &chat.base_url).await;
    let (provider, model) = add_stt_space(
        &mut socket,
        "Polish Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            name: "Research Bot".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
            description: None,
        }),
    )
    .await;
    let chat_id: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let draft = EventDraft::new(
        EventKind::MessageAdded,
        Author::User(owner),
        json!({
            "message": Id::new(),
            "chat": chat_id,
            "text": "Use “Project Aurora” with voice.toml and config_alpha.",
            "run": null,
        }),
    );
    running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "dictation-context",
            vec![draft],
        ))
        .await
        .unwrap();

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(
            provider,
            model,
            Some("en"),
            Some(chat_id),
            true,
        ))
        .await;
    expect_ready(&mut dictate, "whisper-1", false).await;
    dictate.send_pcm(&dictate_pcm(400)).await;
    dictate.send(VoiceDictateClientFrame::Finish).await;
    let (text, raw_text, polished) = expect_final(&mut dictate).await;
    assert_eq!(text, "Tidied text.");
    assert_eq!(raw_text, "raw text");
    assert!(polished);
    assert!(dictate.next().await.is_none());

    let request = stt.requests().pop().unwrap();
    let prompt = multipart_field(&request.body, "prompt").expect("hotword prompt");
    for term in ["Project Aurora", "voice.toml", "config_alpha"] {
        assert!(
            prompt.contains(term),
            "hotword prompt missing {term}: {prompt}"
        );
    }
    let polish_requests = chat.requests();
    assert_eq!(polish_requests.len(), 1);
    let user = polish_requests[0]["messages"][1]["content"]
        .as_str()
        .unwrap();
    assert!(user.contains("Names: Research Bot"), "{user}");
    let context = user
        .lines()
        .find(|line| line.starts_with("Context terms: "))
        .expect("Context terms line");
    for term in ["Project Aurora", "voice.toml", "config_alpha"] {
        assert!(
            context.contains(term),
            "Context terms missing {term}: {context}"
        );
    }
    assert!(user.contains("Transcript: raw text"), "{user}");
    assert_eq!(transcribe_rows(&running, owner).await.len(), 1);

    // A failed tidy pass keeps the raw transcript and still sends Final.
    chat.set_reply(ChatReply::Status(500));
    let mut raw_final = connect_dictation(&running, &token).await;
    raw_final
        .send(start_frame(
            provider,
            model,
            Some("en"),
            Some(chat_id),
            true,
        ))
        .await;
    expect_ready(&mut raw_final, "whisper-1", false).await;
    raw_final.send_pcm(&dictate_pcm(400)).await;
    raw_final.send(VoiceDictateClientFrame::Finish).await;
    let (text, raw_text, polished) = expect_final(&mut raw_final).await;
    assert_eq!(text, "raw text");
    assert_eq!(raw_text, "raw text");
    assert!(!polished);
    assert!(raw_final.next().await.is_none());
    assert_eq!(transcribe_rows(&running, owner).await.len(), 2);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn dictation_rejects_audio_longer_than_130_seconds() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    let (provider, model) = add_stt_space(
        &mut socket,
        "Long Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut dictate = connect_dictation(&running, &token).await;
    dictate
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut dictate, "whisper-1", false).await;
    // One byte past 130 seconds of 16 kHz mono PCM16. The socket cap is
    // recoverable so the client keeps recording and falls back to POST on
    // Finish; the streaming socket itself makes no Provider call.
    let long_audio = vec![1_u8; 130_000 * 32 + 32];
    for chunk in long_audio.chunks(64 * 1024) {
        if dictate
            .socket
            .send(ClientMessage::Binary(chunk.to_vec().into()))
            .await
            .is_err()
        {
            break;
        }
    }
    let (code, message, recoverable) = expect_error(&mut dictate).await;
    assert_eq!(code, "invalid_argument");
    assert!(message.contains("130"), "{message}");
    assert!(
        recoverable,
        "the 130 s cap must allow the client's POST fallback"
    );
    assert!(dictate.next().await.is_none());
    assert_eq!(stt.request_count(), 0);
    assert!(transcribe_rows(&running, owner).await.is_empty());

    // The client keeps the retained Blob after a recoverable Error and
    // finishes through the standalone POST; the socket must not hold the
    // transcription slot or reservation after sending that Error.
    let fallback = post_voice(
        &running,
        Some(&token),
        &format!("?provider={provider}&model={model}"),
        Some("audio/webm"),
        long_audio,
    )
    .await;
    let fallback_status = fallback.status();
    let fallback_body: Value = fallback.json().await.unwrap();
    assert_eq!(fallback_status, reqwest::StatusCode::OK, "{fallback_body}");
    let body = fallback_body;
    assert_eq!(body["text"], json!("unused"));
    assert_eq!(stt.request_count(), 1);
    assert_eq!(transcribe_rows(&running, owner).await.len(), 1);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_a_dictation_socket_releases_the_slot_without_a_ledger_row() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("aborted words")).await;
    let (arrived, release) = stt.hold_next();
    let (provider, model) = add_stt_space(
        &mut socket,
        "Holding Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    let mut first = connect_dictation(&running, &token).await;
    first
        .send(start_frame(provider, model, None, None, false))
        .await;
    expect_ready(&mut first, "whisper-1", false).await;
    first.send_pcm(&dictate_pcm(400)).await;
    first.send(VoiceDictateClientFrame::Finish).await;
    arrived.notified().await;
    drop(first);

    // The next dictation is admitted once the dropped socket's reservation
    // and slot are released.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut second = loop {
        let mut candidate = connect_dictation(&running, &token).await;
        candidate
            .send(start_frame(provider, model, None, None, false))
            .await;
        match candidate.next().await.expect("Ready or Error") {
            VoiceDictateServerFrame::Ready { .. } => break candidate,
            VoiceDictateServerFrame::Error { code, .. } if code == "rate_limited" => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the dropped socket never released its transcription slot"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            other => panic!("unexpected start response: {other:?}"),
        }
    };
    second.send(VoiceDictateClientFrame::Cancel).await;
    assert!(second.next().await.is_none());
    release.notify_one();
    assert!(transcribe_rows(&running, owner).await.is_empty());
    assert_eq!(stt.request_count(), 1);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_timestamp_transcription_advances_across_400_and_falls_back_to_plain() {
    let (directory, running, mut socket, _owner_token, owner) = owner_setup().await;
    add_chat_default(&mut socket, "http://127.0.0.1:9/v1").await;

    // Two candidates: rank-1 custom STT (rejects verbose_json with 400, accepts
    // plain text) and rank-2 gpt-4o-transcribe (also rejects verbose_json with
    // 400). Auto must try verbose_json across both, then fall back once to
    // plain text on candidate 0 (`custom-stt-v2`).
    let calls = Arc::new(std::sync::Mutex::new(Vec::<(String, bool)>::new()));
    let recorded = Arc::clone(&calls);
    let app = axum::Router::new().route(
        "/v1/audio/transcriptions",
        axum::routing::post(move |body: axum::body::Bytes| {
            let recorded = Arc::clone(&recorded);
            async move {
                let text = String::from_utf8_lossy(&body);
                let model = if text.contains("\r\n\r\ncustom-stt-v2\r\n") {
                    "custom-stt-v2"
                } else if text.contains("\r\n\r\ngpt-4o-transcribe\r\n") {
                    "gpt-4o-transcribe"
                } else {
                    "unknown"
                };
                let verbose = text.contains("verbose_json");
                recorded.lock().unwrap().push((model.to_owned(), verbose));
                if verbose {
                    (
                        axum::http::StatusCode::BAD_REQUEST,
                        axum::Json(json!({"error": {"message": "verbose_json not supported"}})),
                    )
                        .into_response()
                } else {
                    (
                        axum::http::StatusCode::OK,
                        axum::Json(json!({"text": "Plain fallback transcript"})),
                    )
                        .into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base_url = format!("http://{addr}/v1");

    add_stt_space(&mut socket, "Voice A", &base_url, "gpt-4o-transcribe", None).await;
    add_stt_space(&mut socket, "Voice B", &base_url, "custom-stt-v2", None).await;

    let (bot_id, chat_id, _computer) = super::create_bot(&mut socket).await;
    let run_id = running.queue_run_for_test(bot_id, chat_id, owner);
    let bot_token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot: bot_id,
        chat: chat_id,
        run: run_id,
        acting: owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });

    let response = http_client()
        .post(format!(
            "{}/api/bot/audio/transcribe?timestamps=1",
            running.url()
        ))
        .bearer_auth(&bot_token)
        .header(reqwest::header::CONTENT_TYPE, "audio/mpeg")
        .body(b"fake-mp3-bytes".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["model"], json!("custom-stt-v2"));
    assert_eq!(body["text"], json!("Plain fallback transcript"));
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            ("custom-stt-v2".to_owned(), true),
            ("gpt-4o-transcribe".to_owned(), true),
            ("custom-stt-v2".to_owned(), false),
        ]
    );

    task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn bot_audio_transcribe_does_not_leak_other_chat_context_terms() {
    let (directory, running, mut socket, owner_token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("ok")).await;
    add_stt_space(&mut socket, "Space Voice", &stt.base_url, "whisper-1", None).await;

    let (bot_id, bot_chat, _computer) = super::create_bot(&mut socket).await;
    let (_other_bot, other_chat, _other_computer) = super::create_bot(&mut socket).await;
    running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "voice-bot-cross-chat-terms",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": Id::new(),
                    "chat": other_chat,
                    "text": "Review \"Project SecretAurora\" and secret_config.toml soon.",
                    "run": null,
                }),
            )],
        ))
        .await
        .unwrap();

    // Sanity check: the user endpoint reads context terms from that chat.
    let user_response = post_voice(
        &running,
        Some(&owner_token),
        &format!("?chat={other_chat}"),
        Some("audio/mpeg"),
        b"audio".to_vec(),
    )
    .await;
    assert_eq!(user_response.status(), reqwest::StatusCode::OK);
    let user_prompt = multipart_field(&stt.requests()[0].body, "prompt")
        .expect("user request should include chat context terms");
    assert!(
        user_prompt.contains("Project SecretAurora"),
        "{user_prompt}"
    );

    // Bot endpoint must ignore `chat=` so a Bot token cannot extract terms
    // from another Chat belonging to the acting User.
    let run_id = running.queue_run_for_test(bot_id, bot_chat, owner);
    let bot_token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot: bot_id,
        chat: bot_chat,
        run: run_id,
        acting: owner,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });
    let bot_response = http_client()
        .post(format!(
            "{}/api/bot/audio/transcribe?chat={other_chat}",
            running.url()
        ))
        .bearer_auth(&bot_token)
        .header(reqwest::header::CONTENT_TYPE, "audio/mpeg")
        .body(b"audio".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(bot_response.status(), reqwest::StatusCode::OK);
    let requests = stt.requests();
    assert_eq!(requests.len(), 2);
    let bot_prompt = multipart_field(&requests[1].body, "prompt");
    assert!(
        bot_prompt.is_none(),
        "bot transcription must not attach prompt terms from another chat: {bot_prompt:?}"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_provider_transcript_for_non_silent_dictation_still_bills() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("   ")).await;
    stt.set_realtime("partial", "   ");
    let (http_provider, http_model) = add_stt_space(
        &mut socket,
        "Empty HTTP Voice",
        &stt.base_url,
        "whisper-1",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;
    let (rt_provider, rt_model) = add_stt_space(
        &mut socket,
        "Empty Realtime Voice",
        &stt.base_url,
        "gpt-4o-transcribe",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;

    // HTTP finalize path returning an empty transcript still bills the call.
    let mut http_dictate = connect_dictation(&running, &token).await;
    http_dictate
        .send(start_frame(http_provider, http_model, None, None, false))
        .await;
    expect_ready(&mut http_dictate, "whisper-1", false).await;
    http_dictate.send_pcm(&dictate_pcm(400)).await;
    http_dictate.send(VoiceDictateClientFrame::Finish).await;
    assert!(matches!(
        http_dictate.next().await.expect("Empty frame"),
        VoiceDictateServerFrame::Empty
    ));
    assert!(http_dictate.next().await.is_none());
    assert_eq!(stt.request_count(), 1);
    assert_eq!(transcribe_rows(&running, owner).await.len(), 1);

    // Realtime streaming path returning an empty transcript also bills.
    let mut rt_dictate = connect_dictation(&running, &token).await;
    rt_dictate
        .send(start_frame(rt_provider, rt_model, None, None, false))
        .await;
    expect_ready(&mut rt_dictate, "gpt-4o-transcribe", true).await;
    rt_dictate.send_pcm(&dictate_pcm(400)).await;
    match rt_dictate.next().await.expect("Partial frame") {
        VoiceDictateServerFrame::Partial { text } => assert_eq!(text, "partial"),
        other => panic!("expected Partial, got {other:?}"),
    }
    rt_dictate.send(VoiceDictateClientFrame::Finish).await;
    assert!(matches!(
        rt_dictate.next().await.expect("Empty frame"),
        VoiceDictateServerFrame::Empty
    ));
    assert!(rt_dictate.next().await.is_none());
    assert_eq!(stt.realtime_sessions(), 1);
    assert_eq!(stt.realtime_commits(), 1);
    assert_eq!(stt.request_count(), 1);
    assert_eq!(transcribe_rows(&running, owner).await.len(), 2);

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_only_dictation_fails_fast_on_connect_error_and_multi_segment_bills_full_audio() {
    let (_directory, running, mut socket, token, owner) = owner_setup().await;
    let stt = FakeStt::start(stt_json("unused")).await;
    // 1. Streaming-only Model (`nova-3`, no HTTP fallback) must fail right away
    //    when its upstream WebSocket refuses the handshake instead of recording
    //    silently until Finish.
    stt.refuse_realtime();
    let (dg_provider, dg_model) = add_stt_space(
        &mut socket,
        "Deepgram Live",
        &stt.base_url,
        "nova-3",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;
    let mut refused = connect_dictation(&running, &token).await;
    refused
        .send(start_frame(dg_provider, dg_model, None, None, false))
        .await;
    expect_ready(&mut refused, "nova-3", true).await;
    let (code, _message, recoverable) = expect_error(&mut refused).await;
    assert_eq!(code, "unavailable");
    assert!(
        recoverable,
        "a streaming-only connect failure surfaces immediately so the client can retry or switch models"
    );
    assert!(refused.next().await.is_none());
    assert_eq!(stt.request_count(), 0);
    assert!(transcribe_rows(&running, owner).await.is_empty());

    // 2. Multi-segment streaming dictation (early Final + final segment) must
    //    bill the full measured recording duration rather than only the last
    //    segment's duration.
    stt.set_realtime("second part", "second part");
    stt.set_realtime_early_finals(&["first part"]);
    let (rt_provider, rt_model) = add_stt_space(
        &mut socket,
        "Multi Segment Voice",
        &stt.base_url,
        "gpt-4o-transcribe",
        Some(priced(0, 0, Some(1_000_000))),
    )
    .await;
    let mut multi = connect_dictation(&running, &token).await;
    multi
        .send(start_frame(rt_provider, rt_model, None, None, false))
        .await;
    expect_ready(&mut multi, "gpt-4o-transcribe", true).await;
    // Send 15 s of PCM (15 * 1000 ms): at 10 audio tokens/s that is 150 tokens,
    // well above the fake provider's single-segment duration.
    for _ in 0..15 {
        multi.send_pcm(&dictate_pcm(1_000)).await;
    }
    // Wait until the early-final segment has been recorded by the dictation
    // handler before sending Finish; otherwise Finish can race ahead of the
    // upstream early final and treat "first part" as the closing Final.
    loop {
        match multi
            .next()
            .await
            .expect("early final preview before Finish")
        {
            VoiceDictateServerFrame::Partial { text } if text == "first part" => break,
            VoiceDictateServerFrame::Partial { .. } => continue,
            other => panic!("expected early-final preview before Finish, got {other:?}"),
        }
    }
    multi.send(VoiceDictateClientFrame::Finish).await;
    let text = loop {
        match multi.next().await.expect("expected Final frame") {
            VoiceDictateServerFrame::Partial { .. } => continue,
            VoiceDictateServerFrame::Final { text, .. } => break text,
            other => panic!("unexpected dictation frame: {other:?}"),
        }
    };
    assert!(
        text.contains("first part") && text.contains("second part"),
        "{text}"
    );
    let rows = transcribe_rows(&running, owner).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(
        rows[0].cost_micro_usd >= 250_000,
        "multi-segment dictation (15 s at $1/min) must bill full measured_ms (>= 250_000 micro-USD): {:?}",
        rows[0]
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    drop(_directory);
}
