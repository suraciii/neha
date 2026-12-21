//! Voice dictation endpoints through the real HTTP server and a scripted STT
//! and chat Provider.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State as AxumState;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use neha::surface::{
    BotCreate, ModelDeclaration, ModelOverrides, ProviderAdd, ProviderEdit, ProviderProtocol,
    SpaceCreditSummary, SpaceQuotaDefaultSet,
};
use neha::usage::{ModelPricing, PricingStatus, ProviderScope, UsageCallKind};
use neha_net::proxy::ProxyConfig;
use neha_record::billing::UsageRecordRow;
use neha_record::state::{ModelView, ProviderView};
use neha_record::store::RecordBackend as _;
use neha_space::config::{DatabasePlan, WorkerPlan};
use neha_space::seam::{
    BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime,
    DeploymentUsageDebit,
};
use neha_space::server::test_support::{TestSessionAuthority, TestSpaceDirectory};
use neha_space::server::{DelegatedSpaceOptions, SpaceOptions};
use neha_space::{DeploymentMode, DeploymentPolicy};
use tokio::sync::Notify;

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

#[derive(Clone)]
enum SttReply {
    Json(Value),
    Status(u16, String),
}

struct Hold {
    arrived: Arc<Notify>,
    release: Arc<Notify>,
}

#[derive(Clone)]
struct SttState {
    requests: Arc<std::sync::Mutex<Vec<RecordedStt>>>,
    reply: Arc<std::sync::Mutex<SttReply>>,
    hold: Arc<std::sync::Mutex<Option<Arc<Hold>>>>,
}

struct FakeStt {
    base_url: String,
    requests: Arc<std::sync::Mutex<Vec<RecordedStt>>>,
    reply: Arc<std::sync::Mutex<SttReply>>,
    hold: Arc<std::sync::Mutex<Option<Arc<Hold>>>>,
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
        };
        let app = Router::new()
            .route("/v1/audio/transcriptions", post(stt_handler))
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
            tools: Some(tools),
            thinking: None,
            pricing,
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
        models: Vec::new(),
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
            vec![declaration(model, true, pricing, None)],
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
            vec![declaration(model, true, pricing, None)],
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
        "scope": "deployment",
        "pricing": {"input": 0, "output": 0, "audio_input_per_minute": 6000},
        "is_default": false,
        "display_name": "Whisper"
    }))
    .unwrap();
    let stub = Arc::new(FakeDelegated {
        catalog: DeploymentModelCatalog {
            providers: vec![provider],
            models: vec![model],
            default_model_id: None,
            funded: true,
            ever_funded: true,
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
    let running = neha_space::server::start_with_options_for_test(options, 0)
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

    let second = post_voice(
        &running,
        Some(&member_token),
        "?duration_ms=1000",
        Some("audio/webm"),
        b"second-audio".to_vec(),
    )
    .await;
    assert_eq!(second.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    let error: Value = second.json().await.unwrap();
    assert_eq!(error["code"], json!("quota"), "{error}");
    assert_eq!(
        stt.request_count(),
        1,
        "the second call is refused before it reaches the Provider"
    );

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
            declarations: vec![declaration("whisper-1", true, None, None)],
            metadata_vendor: None,
            protocol: ProviderProtocol::AnthropicMessages,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "sk-voice-test".to_owned(),
            models: Vec::new(),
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
    assert_eq!(
        config,
        json!({"available": false, "auto": null, "models": []})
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
) -> SpaceCreditSummary {
    let remaining = granted_micro_usd.saturating_sub(spent_micro_usd);
    SpaceCreditSummary {
        granted_micro_usd,
        spent_micro_usd,
        compute_spent_micro_usd: 0,
        model_spent_micro_usd: spent_micro_usd,
        remaining_micro_usd: remaining,
        suspended,
        global_paused,
        low_credit: granted_micro_usd > 0 && remaining.saturating_mul(5) < granted_micro_usd,
        exhausted: remaining == 0 || suspended || global_paused,
    }
}

struct FakeDelegated {
    catalog: DeploymentModelCatalog,
    runtime: DeploymentModelRuntime,
    credit: std::sync::Mutex<Option<SpaceCreditSummary>>,
    debits: std::sync::Mutex<Vec<DeploymentUsageDebit>>,
}

impl DelegatedModels for FakeDelegated {
    fn catalog(&self, _space_id: Id) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
        let catalog = self.catalog.clone();
        Box::pin(async move { Ok(catalog) })
    }

    fn resolve_runtime(
        &self,
        _space_id: Id,
        model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
        let runtime = (model_id == self.runtime.model.id).then(|| self.runtime.clone());
        Box::pin(async move { Ok(runtime) })
    }

    fn space_credit(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'_, Result<Option<SpaceCreditSummary>, String>> {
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
        "scope": "deployment",
        "pricing": {"input": 1000000, "output": 2000000},
        "is_default": false,
        "display_name": "GPT-4o Transcribe"
    }))
    .unwrap();
    let stub = Arc::new(FakeDelegated {
        catalog: DeploymentModelCatalog {
            providers: vec![provider],
            models: vec![model],
            default_model_id: None,
            funded: true,
            ever_funded: true,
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
    let running = neha_space::server::start_with_options_for_test(options, 0)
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
