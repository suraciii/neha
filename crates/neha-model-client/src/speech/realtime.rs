//! Realtime speech over WebSockets: transcription in, synthesis out.
//!
//! Two transcription dialects turn a live 16 kHz PCM stream into partial and
//! final transcripts: OpenAI Realtime Transcription and DashScope Qwen3-ASR
//! Realtime. DashScope CosyVoice turns text into a stream of 24 kHz PCM; a
//! synthesis session keeps its socket across tasks, so text queued after one
//! task finished starts the next on the same connection. Each session owns
//! one socket and a background task that speaks the wire protocol, so a
//! caller only pushes audio or text and reads shared events. A session never
//! retries: a failed connection or task comes back as an error, and the
//! caller falls back to the batch endpoints.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use neha::redact::SecretSet;
use neha::surface::ProviderProtocol;
use neha::usage::{ProviderScope, Usage};
use reqwest::dns::Resolve;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::Error as WsError;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, client_async_tls_with_config};

use super::{ModelClient, ModelError, map_status, request_error};
use crate::{TransportKind, classify_transport, http_status_detail, truncate_detail};

/// The largest WebSocket message accepted from a Provider.
const MAX_WS_MESSAGE_BYTES: usize = 1024 * 1024;
/// How long the WebSocket handshake may take, the same as an HTTP connection.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a finished transcription session waits for the transcript of the
/// utterance it committed before it closes on its own.
const FINAL_WAIT: Duration = Duration::from_secs(5);
/// How long a finished synthesis task waits for the Provider to say the audio
/// is complete before it closes on its own; a long sentence takes a while.
const TTS_FINISH_WAIT: Duration = Duration::from_secs(30);
/// How long a closing handshake may take before the socket is dropped.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a CosyVoice task may take to confirm `task-started` after its
/// `run-task` request.
const TASK_START_TIMEOUT: Duration = Duration::from_secs(10);

/// The realtime transcription protocol a Model speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SttDialect {
    /// OpenAI Realtime Transcription, which reads 24 kHz `pcm16`.
    OpenAi,
    /// DashScope Qwen3-ASR Realtime, which reads 16 kHz `pcm`.
    DashScopeQwen,
}

impl From<neha::model::StreamingTranscribeKind> for SttDialect {
    fn from(kind: neha::model::StreamingTranscribeKind) -> Self {
        match kind {
            neha::model::StreamingTranscribeKind::OpenAiRealtime => Self::OpenAi,
            neha::model::StreamingTranscribeKind::DashScopeQwenRealtime => Self::DashScopeQwen,
        }
    }
}

/// How eagerly a Provider's semantic voice activity detection ends a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SttEagerness {
    /// Wait longer before ending a turn.
    Low,
    /// End a turn with a balanced pause.
    Medium,
    /// End a turn promptly.
    High,
    /// Let the Provider choose its own threshold.
    Auto,
}

impl SttEagerness {
    /// The value the Provider's wire protocol names.
    fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Auto => "auto",
        }
    }
}

/// Which upstream voice activity detection tells the session an utterance
/// began and ended.
///
/// `None` on [`RealtimeSttRequest::turn_detection`] leaves turn detection off
/// and keeps the client's explicit `commit` protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SttTurnDetection {
    /// The Provider's semantic end-of-turn model (OpenAI Realtime).
    SemanticVad {
        /// How eagerly a turn ends.
        eagerness: SttEagerness,
    },
    /// A silence-threshold server VAD.
    ServerVad,
}

/// One realtime transcription session request to a Provider.
pub struct RealtimeSttRequest<'a> {
    /// The Provider's base address, such as `https://api.openai.com/v1`.
    pub base_url: &'a str,
    /// The Provider's API key; an empty key attaches no Authorization header.
    pub api_key: &'a str,
    /// The Model's name at the Provider.
    pub model: &'a str,
    /// The Provider's identifier, for logs.
    pub provider: &'a str,
    /// Whether this call targets an Operator-configured Deployment Provider or
    /// a tenant-configured Space/Personal Provider.
    pub provider_scope: ProviderScope,
    /// The protocol the Provider speaks for its batch endpoints.
    pub protocol: ProviderProtocol,
    /// The realtime protocol the Provider speaks.
    pub dialect: SttDialect,
    /// The language the speech is expected to be in; `None` lets the Provider
    /// detect it.
    pub language: Option<&'a str>,
    /// Which upstream voice activity detection drives utterances; `None`
    /// leaves turn detection off for the client's own `commit` protocol.
    pub turn_detection: Option<SttTurnDetection>,
}

/// One event of a realtime transcription session, in the order the Provider
/// produced it. `Closed` is always last.
#[derive(Debug)]
pub enum SttEvent {
    /// The session is configured and accepts audio.
    Ready,
    /// The Provider heard speech begin.
    SpeechStarted,
    /// The Provider heard speech end; a final transcript follows when one
    /// was produced.
    SpeechStopped,
    /// The Provider's current text of the utterance in progress.
    Partial(String),
    /// The Provider finished an utterance. `duration_ms` is the length of the
    /// 16 kHz audio the session sent for it.
    Final {
        text: String,
        duration_ms: Option<u64>,
    },
    /// The transcription of one item failed; with turn detection the session
    /// stays open for the next utterance.
    ItemFailed,
    /// The Provider reported a failure, or the connection failed; the session
    /// ends right after.
    Error(ModelError),
    /// The session ended; nothing follows.
    Closed,
}

/// A live transcription session over one WebSocket.
///
/// The methods queue work for the session's own task and return at once.
/// Dropping the session closes the socket.
pub struct RealtimeSttSession {
    commands: mpsc::UnboundedSender<SttCommand>,
    events: mpsc::UnboundedReceiver<SttEvent>,
    closed: Arc<AtomicBool>,
    /// The bytes of 16 kHz audio sent since the last commit.
    uncommitted: Arc<AtomicU64>,
}

/// What the session task writes next, in queue order.
enum SttCommand {
    /// 16 kHz mono PCM16 bytes to append.
    Audio(Vec<u8>),
    /// End the utterance; `milliseconds` is the audio sent for it.
    Commit { milliseconds: u64 },
    /// Finish the session once the committed utterance is transcribed.
    Finish,
}

impl RealtimeSttSession {
    /// Appends 16 kHz mono PCM16 bytes to the utterance in progress.
    ///
    /// Any chunk size is accepted; the session resamples for a Provider that
    /// reads another rate and queues the audio even before `Ready` is read.
    pub fn send_pcm16(&self, pcm16le_16k: &[u8]) {
        self.uncommitted
            .fetch_add(pcm16le_16k.len() as u64, Ordering::SeqCst);
        self.queue(SttCommand::Audio(pcm16le_16k.to_vec()));
    }

    /// Ends the utterance in progress; the Provider answers it with a
    /// [`SttEvent::Final`].
    pub fn commit(&self) {
        let bytes = self.uncommitted.swap(0, Ordering::SeqCst);
        self.queue(SttCommand::Commit {
            milliseconds: bytes / 32,
        });
    }

    /// Ends the session once the Provider transcribed the committed utterance.
    pub fn finish(&self) {
        self.queue(SttCommand::Finish);
    }

    /// The session's events, oldest first.
    pub fn events(&mut self) -> &mut mpsc::UnboundedReceiver<SttEvent> {
        &mut self.events
    }

    /// Whether the session ended, so later audio is dropped.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn queue(&self, command: SttCommand) {
        if self.commands.send(command).is_err() {
            self.closed.store(true, Ordering::SeqCst);
        }
    }
}

/// One CosyVoice synthesis session request to a Provider.
pub struct CosyVoiceRequest<'a> {
    /// The Provider's base address, such as `https://dashscope.aliyuncs.com/compatible-mode/v1`.
    pub base_url: &'a str,
    /// The Provider's API key; an empty key attaches no Authorization header.
    pub api_key: &'a str,
    /// The Model's name at the Provider, such as `cosyvoice-v2`.
    pub model: &'a str,
    /// The Provider's identifier, for logs.
    pub provider: &'a str,
    /// Whether this call targets an Operator-configured Deployment Provider or
    /// a tenant-configured Space/Personal Provider.
    pub provider_scope: ProviderScope,
    /// The protocol the Provider speaks for its batch endpoints.
    pub protocol: ProviderProtocol,
    /// The voice to read in; `None` uses the Model's default system voice.
    /// A Model that ships no system voice (the v3.5 family) requires one.
    pub voice: Option<&'a str>,
    /// The sample rate of the PCM audio to return, such as `24000`.
    pub sample_rate: u32,
}

/// The system voice a CosyVoice Model reads in when a request names none.
///
/// Each CosyVoice generation ships its own default voice. The v3.5 family
/// has no system voices, and an unrecognized Model has no default the client
/// can vouch for, so both return `None` and the caller must name a voice.
#[must_use]
pub fn default_cosyvoice_voice(model: &str) -> Option<&'static str> {
    let lower = model.trim().to_ascii_lowercase();
    // A vendor prefix, such as `dashscope/cosyvoice-v2`, names the same Model.
    let name = lower.rsplit('/').next().unwrap_or(lower.as_str());
    match name {
        "cosyvoice-v1" => Some("longxiaochun"),
        "cosyvoice-v2" => Some("longxiaochun_v2"),
        "cosyvoice-v3-flash" | "cosyvoice-v3-plus" => Some("longanyang"),
        _ => None,
    }
}

/// One event of a CosyVoice synthesis session, in the order the Provider
/// produced it. `Finished` ends one task and leaves the session open for the
/// next text; `Closed` is always last.
#[derive(Debug)]
pub enum TtsEvent {
    /// The next bytes of mono PCM16 audio at the requested sample rate.
    Audio(Vec<u8>),
    /// The Provider began to synthesize one of the sentences it read the
    /// task's text into.
    SentenceStarted {
        /// The sentence's position in the task, from 0.
        index: u32,
        /// The text the Provider synthesizes for this sentence.
        text: String,
    },
    /// The Provider finished synthesizing one sentence.
    SentenceEnded {
        /// The sentence's position in the task, from 0.
        index: u32,
        /// The text the Provider synthesized for this sentence.
        text: String,
        /// The character usage of the whole task so far, when the Provider
        /// reported it on this event; the caller reads it but never sums it
        /// across events.
        characters: Option<u64>,
    },
    /// The Provider finished the task's text; its audio is complete and the
    /// session awaits the next text on the same socket.
    Finished,
    /// The Provider rejected or failed the task, or the connection failed.
    Error(ModelError),
    /// The session ended; nothing follows.
    Closed,
}

/// A CosyVoice synthesis session over one WebSocket, which runs one task at a
/// time and keeps the socket between them.
///
/// The methods queue work for the session's own task and return at once.
/// Dropping the session closes the socket.
pub struct CosyVoiceSession {
    commands: mpsc::UnboundedSender<TtsCommand>,
    events: mpsc::UnboundedReceiver<TtsEvent>,
    closed: Arc<AtomicBool>,
}

enum TtsCommand {
    /// Text for the running task; with no task running, text starts the next.
    Text(String),
    /// Finish the running task once the text is synthesized; with no task
    /// running, the request is ignored.
    Finish,
}

impl CosyVoiceSession {
    /// Queues text for the Provider to synthesize after what it has.
    ///
    /// Once a task finished, the next text starts a new task on the same
    /// socket before it is sent; queued texts keep their order.
    pub fn send_text(&self, text: &str) {
        self.queue(TtsCommand::Text(text.to_owned()));
    }

    /// Ends the task; the Provider answers with [`TtsEvent::Finished`] once
    /// the audio is complete, and the session stays open for the next text.
    /// With no task running, the request is ignored.
    pub fn finish(&self) {
        self.queue(TtsCommand::Finish);
    }

    /// The session's events, oldest first.
    pub fn events(&mut self) -> &mut mpsc::UnboundedReceiver<TtsEvent> {
        &mut self.events
    }

    /// Whether the session ended, so later text is dropped.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn queue(&self, command: TtsCommand) {
        if self.commands.send(command).is_err() {
            self.closed.store(true, Ordering::SeqCst);
        }
    }
}

/// The synthesis parameters every task of one CosyVoice session runs with.
struct TtsParameters {
    /// The Model's name at the Provider, such as `cosyvoice-v2`.
    model: String,
    /// The voice to read in.
    voice: String,
    /// The sample rate of the PCM audio to return, such as `24000`.
    sample_rate: u32,
}

impl TtsParameters {
    /// The `run-task` request that starts task `task_id` with these
    /// parameters.
    fn run_task(&self, task_id: &str) -> Value {
        json!({
            "header": {
                "action": "run-task",
                "task_id": task_id,
                "streaming": "duplex",
            },
            "payload": {
                "task_group": "audio",
                "task": "tts",
                "function": "SpeechSynthesizer",
                "model": self.model,
                "input": {},
                "parameters": {
                    "text_type": "PlainText",
                    "voice": self.voice,
                    "format": "pcm",
                    "sample_rate": self.sample_rate,
                },
            },
        })
    }
}

/// One Provider WebSocket address with the headers its handshake carries.
struct Endpoint {
    url: String,
    headers: Vec<(&'static str, String)>,
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

impl ModelClient {
    /// Opens one realtime transcription session on a Model that transcribes
    /// a live audio stream.
    ///
    /// The session is configured before the call returns, so audio can be
    /// appended at once; a refused handshake, an address the outbound policy
    /// refuses, or a deployment that routes tenant requests through an
    /// outbound proxy (which cannot carry this WebSocket) is an error for the
    /// caller to fall back on. The connection is attempted once.
    pub async fn connect_realtime_stt(
        &self,
        request: RealtimeSttRequest<'_>,
    ) -> Result<RealtimeSttSession, ModelError> {
        if request.protocol == ProviderProtocol::AnthropicMessages {
            return Err(request_error(
                "the Anthropic Messages protocol does not support realtime transcription",
            ));
        }
        let endpoint = stt_endpoint(&request)?;
        let secrets = scrub_set(request.api_key);
        let mut socket = self.open_socket(&endpoint, request.provider_scope).await?;
        let turn_detection = turn_detection_settings(request.dialect, request.turn_detection);
        let session = match request.dialect {
            SttDialect::OpenAi => json!({
                "type": "transcription_session.update",
                "session": {
                    "input_audio_format": "pcm16",
                    "input_audio_transcription": transcription_settings(
                        Some(request.model),
                        request.language,
                    ),
                    "turn_detection": turn_detection,
                },
            }),
            SttDialect::DashScopeQwen => json!({
                "type": "session.update",
                "session": {
                    "input_audio_format": "pcm",
                    "sample_rate": 16000,
                    "input_audio_transcription": transcription_settings(None, request.language),
                    "turn_detection": turn_detection,
                },
            }),
        };
        send_json(&mut socket, &with_event_id(request.dialect, session)).await?;
        tracing::debug!(
            target: "neha::model",
            event = "model.realtime_stt_opened",
            provider = %request.provider,
            model = %request.model,
            dialect = ?request.dialect,
            "the realtime transcription session is configured"
        );
        let (commands, queued) = mpsc::unbounded_channel();
        let (events, received) = mpsc::unbounded_channel();
        let closed = Arc::new(AtomicBool::new(false));
        tokio::spawn(stt_task(
            socket,
            request.dialect,
            request.turn_detection.is_some(),
            queued,
            events,
            Arc::clone(&closed),
            secrets,
        ));
        Ok(RealtimeSttSession {
            commands,
            events: received,
            closed,
            uncommitted: Arc::new(AtomicU64::new(0)),
        })
    }

    /// Opens one CosyVoice synthesis session and starts its first task.
    ///
    /// The Provider's `task-started` event is awaited before the call
    /// returns, so text can be appended at once and no text or finish frame
    /// can reach the wire before the task runs. A refused handshake, a task
    /// the Provider fails before it starts, or a policy refusal is an error
    /// for the caller to fall back on; a task that fails after it started
    /// arrives as a [`TtsEvent::Error`]. The connection is attempted once,
    /// and the session keeps it for every later task.
    pub async fn connect_cosyvoice_tts(
        &self,
        request: CosyVoiceRequest<'_>,
    ) -> Result<CosyVoiceSession, ModelError> {
        if request.protocol == ProviderProtocol::AnthropicMessages {
            return Err(request_error(
                "the Anthropic Messages protocol does not support speech synthesis",
            ));
        }
        let voice = match request
            .voice
            .map(str::trim)
            .filter(|voice| !voice.is_empty())
        {
            Some(voice) => voice,
            None => default_cosyvoice_voice(request.model).ok_or_else(|| {
                request_error(format!(
                    "the CosyVoice Model {} has no default voice; set a voice explicitly",
                    request.model.trim()
                ))
            })?,
        };
        let parameters = TtsParameters {
            model: request.model.to_owned(),
            voice: voice.to_owned(),
            sample_rate: request.sample_rate,
        };
        let endpoint = tts_endpoint(&request)?;
        let secrets = scrub_set(request.api_key);
        let mut socket = self.open_socket(&endpoint, request.provider_scope).await?;
        let task_id = neha::id::Id::new().to_string();
        send_json(&mut socket, &parameters.run_task(&task_id)).await?;
        await_task_started(&mut socket, &secrets).await?;
        tracing::debug!(
            target: "neha::model",
            event = "model.cosyvoice_task_started",
            provider = %request.provider,
            model = %request.model,
            "the first CosyVoice task is started"
        );
        let (commands, queued) = mpsc::unbounded_channel();
        let (events, received) = mpsc::unbounded_channel();
        let closed = Arc::new(AtomicBool::new(false));
        tokio::spawn(tts_task(
            socket,
            parameters,
            task_id,
            queued,
            events,
            Arc::clone(&closed),
            secrets,
        ));
        Ok(CosyVoiceSession {
            commands,
            events: received,
            closed,
        })
    }

    /// Opens a WebSocket to `endpoint` under the egress rules an HTTP request
    /// of `scope` follows.
    ///
    /// Name policy checks, DNS resolution, dialing, TLS, and the WebSocket
    /// handshake share one [`HANDSHAKE_TIMEOUT`] deadline, so a blackholed
    /// address fails instead of hanging past it.
    async fn open_socket(
        &self,
        endpoint: &Endpoint,
        scope: ProviderScope,
    ) -> Result<Socket, ModelError> {
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, self.dial_socket(endpoint, scope)).await {
            Ok(result) => result,
            Err(_) => Err(handshake_timeout()),
        }
    }

    /// Resolves, dials, and handshakes one Provider socket with no deadline of
    /// its own; [`open_socket`](Self::open_socket) bounds the whole exchange.
    ///
    /// A Deployment Provider is trusted. A tenant Provider is refused when
    /// the deployment routes tenant requests through an outbound proxy, which
    /// cannot carry this socket; its host is checked before DNS, and unless
    /// the deployment allows private endpoints its DNS answers are filtered
    /// like an HTTP request's. `wss` uses rustls with the native root store.
    async fn dial_socket(
        &self,
        endpoint: &Endpoint,
        scope: ProviderScope,
    ) -> Result<Socket, ModelError> {
        let security = &self.security;
        if scope != ProviderScope::Deployment && security.outbound_proxy.is_some() {
            return Err(ModelError::Transport {
                kind: TransportKind::Policy,
                detail: "realtime speech cannot run through the deployment's outbound proxy; the batch speech endpoint serves this call".to_owned(),
            });
        }
        let url = reqwest::Url::parse(&endpoint.url).map_err(|_| invalid_url())?;
        let host = url.host_str().unwrap_or_default().to_owned();
        let port = url.port_or_known_default().unwrap_or(443);
        let stream = if scope == ProviderScope::Deployment || self.unrestricted {
            TcpStream::connect((host.as_str(), port))
                .await
                .map_err(|error| io_error(&error))?
        } else {
            if !crate::private_endpoints_for_test()
                && !neha_net::net::endpoint_is_allowed(security, &host, false)
            {
                return Err(policy_refusal());
            }
            let resolver = neha_net::net::EgressResolver::with_allowlist(
                false,
                Arc::clone(&security.outbound_allowlist),
            );
            let name = host
                .parse::<reqwest::dns::Name>()
                .map_err(|_| invalid_url())?;
            let addresses: Vec<SocketAddr> = resolver
                .resolve(name)
                .await
                .map_err(|error| boxed_error(&*error))?
                .map(|address| SocketAddr::new(address.ip(), port))
                .collect();
            TcpStream::connect(addresses.as_slice())
                .await
                .map_err(|error| io_error(&error))?
        };
        let mut handshake = endpoint
            .url
            .as_str()
            .into_client_request()
            .map_err(|_| invalid_url())?;
        for (name, value) in &endpoint.headers {
            let value = HeaderValue::from_str(value).map_err(|_| {
                request_error("the Provider credential cannot be sent as an Authorization header")
            })?;
            handshake.headers_mut().insert(*name, value);
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_WS_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_WS_MESSAGE_BYTES));
        // Audio frames are small and time-sensitive; Nagle would only batch
        // them behind an unacknowledged one.
        let _ = stream.set_nodelay(true);
        match client_async_tls_with_config(handshake, stream, Some(config), None).await {
            Ok((socket, _response)) => Ok(socket),
            Err(WsError::Http(response)) => Err(http_error(response.status())),
            Err(error) => Err(ws_error(error)),
        }
    }
}

/// The address and headers of a realtime transcription session.
fn stt_endpoint(request: &RealtimeSttRequest<'_>) -> Result<Endpoint, ModelError> {
    let mut url = parse_base(request.base_url)?;
    let mut headers = bearer(request.api_key)?;
    match request.dialect {
        SttDialect::OpenAi => {
            push_segment(&mut url, "realtime");
            url.query_pairs_mut().append_pair("intent", "transcription");
            headers.push(("openai-beta", "realtime=v1".to_owned()));
        }
        SttDialect::DashScopeQwen => {
            dashscope_segment(&mut url, "realtime");
            url.query_pairs_mut().append_pair("model", request.model);
        }
    }
    Ok(Endpoint {
        url: url.to_string(),
        headers,
    })
}

/// The address and headers of a CosyVoice synthesis task.
fn tts_endpoint(request: &CosyVoiceRequest<'_>) -> Result<Endpoint, ModelError> {
    let mut url = parse_base(request.base_url)?;
    dashscope_segment(&mut url, "inference");
    Ok(Endpoint {
        url: url.to_string(),
        headers: bearer(request.api_key)?,
    })
}

/// The base address as a `ws` or `ws`-over-TLS URL.
fn parse_base(base_url: &str) -> Result<reqwest::Url, ModelError> {
    let mut url = reqwest::Url::parse(base_url.trim_end_matches('/')).map_err(|_| invalid_url())?;
    let scheme = match url.scheme() {
        "https" | "wss" => "wss",
        "http" | "ws" => "ws",
        _ => return Err(invalid_url()),
    };
    url.set_scheme(scheme).map_err(|_| invalid_url())?;
    Ok(url)
}

/// Appends `segment` to the base path, keeping any prefix the base carries.
fn push_segment(url: &mut reqwest::Url, segment: &str) {
    let mut path = url.path().trim_end_matches('/').to_owned();
    path.push('/');
    path.push_str(segment);
    url.set_path(&path);
}

/// Points the URL at a DashScope WebSocket endpoint, which lives under
/// `/api-ws/v1` on the base's host; a base that already names that prefix
/// keeps its own path.
fn dashscope_segment(url: &mut reqwest::Url, segment: &str) {
    let base = if url.path().contains("/api-ws/v1") {
        url.path().trim_end_matches('/')
    } else {
        "/api-ws/v1"
    };
    url.set_path(&format!("{base}/{segment}"));
}

/// The Authorization header an API key attaches; an empty key attaches none.
fn bearer(api_key: &str) -> Result<Vec<(&'static str, String)>, ModelError> {
    if api_key.trim().is_empty() {
        return Ok(Vec::new());
    }
    let value = format!("Bearer {}", api_key.trim());
    if HeaderValue::from_str(&value).is_err() {
        return Err(request_error(
            "the Provider credential cannot be sent as an Authorization header",
        ));
    }
    Ok(vec![("authorization", value)])
}

/// The secrets a Provider error message is scrubbed of.
fn scrub_set(api_key: &str) -> SecretSet {
    if api_key.trim().is_empty() {
        SecretSet::empty()
    } else {
        SecretSet::single(api_key.trim())
    }
}

/// The `input_audio_transcription` object of a realtime session update.
///
/// `language` is carried only when the caller named one; omitting the field
/// lets the Provider detect the language, where `null` is not a language.
/// OpenAI names its transcription Model here while DashScope's Qwen session
/// already carries the Model in the socket URL.
fn transcription_settings(model: Option<&str>, language: Option<&str>) -> Value {
    let mut settings = serde_json::Map::new();
    if let Some(model) = model {
        settings.insert("model".to_owned(), Value::String(model.to_owned()));
    }
    if let Some(language) = language {
        settings.insert("language".to_owned(), Value::String(language.to_owned()));
    }
    Value::Object(settings)
}

/// The `turn_detection` object of a realtime session update.
///
/// `None` leaves turn detection off for the client's explicit commit
/// protocol. DashScope's Qwen session has no semantic VAD mode, so a semantic
/// request resolves to its server VAD settings.
fn turn_detection_settings(dialect: SttDialect, detection: Option<SttTurnDetection>) -> Value {
    match (dialect, detection) {
        (_, None) => Value::Null,
        (SttDialect::OpenAi, Some(SttTurnDetection::SemanticVad { eagerness })) => json!({
            "type": "semantic_vad",
            "eagerness": eagerness.as_str(),
        }),
        (SttDialect::OpenAi, Some(SttTurnDetection::ServerVad)) => json!({
            "type": "server_vad",
            "threshold": 0.5,
            "prefix_padding_ms": 300,
            "silence_duration_ms": 500,
        }),
        (
            SttDialect::DashScopeQwen,
            Some(SttTurnDetection::SemanticVad { .. } | SttTurnDetection::ServerVad),
        ) => json!({
            "type": "server_vad",
            "threshold": 0.2,
            "silence_duration_ms": 400,
        }),
    }
}

/// Adds the fresh `event_id` every DashScope Qwen client event carries.
///
/// DashScope echoes the id on the events that answer a client event; OpenAI
/// Realtime addresses its events by type alone, so its frames stay bare.
fn with_event_id(dialect: SttDialect, mut frame: Value) -> Value {
    if dialect == SttDialect::DashScopeQwen {
        frame["event_id"] = Value::String(neha::id::Id::new().to_string());
    }
    frame
}

/// The session task: writes queued audio and commands, reads the Provider's
/// frames, and maps them onto the event channel until either side ends.
async fn stt_task(
    socket: Socket,
    dialect: SttDialect,
    vad: bool,
    mut commands: mpsc::UnboundedReceiver<SttCommand>,
    events: mpsc::UnboundedSender<SttEvent>,
    closed: Arc<AtomicBool>,
    secrets: SecretSet,
) {
    let (mut writer, mut reader) = socket.split();
    let mut resampler = Resampler16To24::default();
    // The audio length of each committed utterance, oldest first, and the
    // 16 kHz PCM16 bytes sent since the last commit and the last transcript.
    let mut committed: VecDeque<u64> = VecDeque::new();
    let mut uncommitted_bytes = 0_u64;
    let mut since_final_bytes = 0_u64;
    // In VAD mode, audio bytes are cumulative and speech starts queue their
    // byte offsets, so overlapping utterances keep their own duration even
    // when audio arrives in sub-millisecond (< 32-byte) chunks.
    let mut vad_audio_bytes = 0_u64;
    let mut speech_starts: VecDeque<u64> = VecDeque::new();
    let mut close_after_final = false;
    let mut deadline: Option<tokio::time::Instant> = None;
    // The command that ended a run of queued audio while it was coalesced.
    let mut held: Option<SttCommand> = None;
    let _ = events.send(SttEvent::Ready);
    let outcome = loop {
        tokio::select! {
            biased;
            command = async {
                match held.take() {
                    Some(command) => Some(command),
                    None => commands.recv().await,
                }
            } => match command {
                None => break Ok(()),
                Some(SttCommand::Audio(bytes)) => {
                    let mut audio = bytes;
                    // Audio queued behind this chunk joins one frame; a
                    // command found among it is handled next.
                    loop {
                        match commands.try_recv() {
                            Ok(SttCommand::Audio(more)) => audio.extend_from_slice(&more),
                            Ok(other) => {
                                held = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    let byte_len = audio.len() as u64;
                    uncommitted_bytes = uncommitted_bytes.saturating_add(byte_len);
                    since_final_bytes = since_final_bytes.saturating_add(byte_len);
                    if vad {
                        vad_audio_bytes = vad_audio_bytes.saturating_add(byte_len);
                    }
                    let payload = match dialect {
                        SttDialect::OpenAi => STANDARD.encode(resampler.push(&audio)),
                        SttDialect::DashScopeQwen => STANDARD.encode(&audio),
                    };
                    let frame = with_event_id(
                        dialect,
                        json!({"type": "input_audio_buffer.append", "audio": payload}),
                    );
                    if let Err(error) = send_json(&mut writer, &frame).await {
                        break Err(error);
                    }
                }
                Some(SttCommand::Commit { milliseconds }) => {
                    committed.push_back(milliseconds);
                    uncommitted_bytes = 0;
                    if let Err(error) = commit(&mut writer, dialect).await {
                        break Err(error);
                    }
                }
                Some(SttCommand::Finish) => {
                    let sent_bytes = uncommitted_bytes;
                    uncommitted_bytes = 0;
                    let written = match dialect {
                        // DashScope ends its session; the socket closes on
                        // `session.finished`.
                        SttDialect::DashScopeQwen => {
                            send_json(
                                &mut writer,
                                &with_event_id(dialect, json!({"type": "session.finish"})),
                            )
                            .await
                        }
                        // With turn detection the Provider ends utterances
                        // itself: Finish must not commit audio it never asked
                        // for, and no transcript is pending. Without it,
                        // OpenAI transcribes the buffer committed here, and the
                        // socket closes after that transcript. A session whose
                        // audio was already committed (including one whose final
                        // transcript arrived first) is not committed a second
                        // time: only audio after the last commit is sent again.
                        SttDialect::OpenAi if vad || sent_bytes == 0 => Ok(()),
                        SttDialect::OpenAi => {
                            committed.push_back(sent_bytes / 32);
                            commit(&mut writer, dialect).await
                        }
                    };
                    if let Err(error) = written {
                        break Err(error);
                    }
                    close_after_final = true;
                    deadline = Some(tokio::time::Instant::now() + FINAL_WAIT);
                }
            },
            frame = reader.next() => match frame {
                None | Some(Ok(Message::Close(_))) => break Ok(()),
                Some(Ok(Message::Text(text))) => {
                    let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                        continue;
                    };
                    match stt_frame(&value, &secrets) {
                        Some(SttFrame::SpeechStarted) => {
                            if vad {
                                speech_starts.push_back(vad_audio_bytes);
                            }
                            let _ = events.send(SttEvent::SpeechStarted);
                        }
                        Some(SttFrame::SpeechStopped) => {
                            let _ = events.send(SttEvent::SpeechStopped);
                        }
                        Some(SttFrame::Partial(text)) => {
                            let _ = events.send(SttEvent::Partial(text));
                        }
                        Some(SttFrame::Final(text)) => {
                            let duration_ms = if vad {
                                speech_starts
                                    .pop_front()
                                    .map(|start| vad_audio_bytes.saturating_sub(start) / 32)
                            } else {
                                let duration =
                                    committed.pop_front().or(Some(since_final_bytes / 32));
                                since_final_bytes = 0;
                                duration
                            };
                            let _ = events.send(SttEvent::Final { text, duration_ms });
                            if close_after_final {
                                break Ok(());
                            }
                        }
                        Some(SttFrame::ItemFailed(error)) => {
                            if vad {
                                // One item failed; the session and its next
                                // utterance continue, so no Error/Closed.
                                speech_starts.pop_front();
                                let _ = events.send(SttEvent::ItemFailed);
                            } else {
                                break Err(error);
                            }
                        }
                        Some(SttFrame::Finished) => break Ok(()),
                        Some(SttFrame::Failed(error)) => break Err(error),
                        None => {}
                    }
                }
                Some(Ok(Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                Some(Err(error)) => break Err(ws_error(error)),
            },
            _ = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)), if deadline.is_some() => break Ok(()),
        }
    };
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, writer.close()).await;
    if let Err(error) = outcome {
        let _ = events.send(SttEvent::Error(error));
    }
    closed.store(true, Ordering::SeqCst);
    let _ = events.send(SttEvent::Closed);
}

/// Writes the commit that ends the utterance in progress.
async fn commit<S>(writer: &mut S, dialect: SttDialect) -> Result<(), ModelError>
where
    S: Sink<Message, Error = WsError> + Unpin,
{
    send_json(
        writer,
        &with_event_id(dialect, json!({"type": "input_audio_buffer.commit"})),
    )
    .await
}

/// Waits for the `task-started` event that opens a CosyVoice task.
///
/// A `task-failed` event before the task starts is that error, scrubbed of
/// the credential; a connection the Provider closes, or a task that never
/// starts, is a transport failure. Other frames before `task-started`,
/// sentence events included, are ignored.
async fn await_task_started<R>(reader: &mut R, secrets: &SecretSet) -> Result<(), ModelError>
where
    R: Stream<Item = Result<Message, WsError>> + Unpin,
{
    let started = async {
        loop {
            match reader.next().await {
                None | Some(Ok(Message::Close(_))) => return Err(closed_error()),
                Some(Ok(Message::Text(text))) => {
                    let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                        continue;
                    };
                    match tts_frame(&value, secrets) {
                        Some(TtsFrame::Started) => return Ok(()),
                        Some(TtsFrame::Failed(error)) => return Err(error),
                        Some(
                            TtsFrame::Finished
                            | TtsFrame::SentenceStarted { .. }
                            | TtsFrame::SentenceEnded { .. },
                        )
                        | None => {}
                    }
                }
                Some(Ok(
                    Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_),
                )) => {}
                Some(Err(error)) => return Err(ws_error(error)),
            }
        }
    };
    match tokio::time::timeout(TASK_START_TIMEOUT, started).await {
        Ok(result) => result,
        Err(_) => Err(timeout_error("the CosyVoice task did not start in time")),
    }
}

/// The CosyVoice session task: writes the text, reads the audio, and maps
/// each task's events onto the event channel until either side ends.
///
/// A `task-finished` event ends the task but not the socket: the next text
/// starts a new task on it, and `finish` with no task running sends nothing.
async fn tts_task(
    socket: Socket,
    parameters: TtsParameters,
    task_id: String,
    mut commands: mpsc::UnboundedReceiver<TtsCommand>,
    events: mpsc::UnboundedSender<TtsEvent>,
    closed: Arc<AtomicBool>,
    secrets: SecretSet,
) {
    let (mut writer, mut reader) = socket.split();
    // The running task; `None` while the socket idles between tasks.
    let mut task_id = Some(task_id);
    let mut deadline: Option<tokio::time::Instant> = None;
    let outcome = loop {
        tokio::select! {
            biased;
            command = commands.recv() => match command {
                None => break Ok(()),
                Some(TtsCommand::Text(text)) => {
                    let task = match task_id.clone() {
                        Some(task) => task,
                        None => {
                            // The socket idles: start the next task, and
                            // send no text before the Provider started it.
                            let task = neha::id::Id::new().to_string();
                            if let Err(error) = send_json(&mut writer, &parameters.run_task(&task)).await {
                                break Err(error);
                            }
                            if let Err(error) = await_task_started(&mut reader, &secrets).await {
                                break Err(error);
                            }
                            task_id = Some(task.clone());
                            task
                        }
                    };
                    let frame = json!({
                        "header": {"action": "continue-task", "task_id": task, "streaming": "duplex"},
                        "payload": {"input": {"text": text}},
                    });
                    if let Err(error) = send_json(&mut writer, &frame).await {
                        break Err(error);
                    }
                }
                Some(TtsCommand::Finish) => {
                    // Only a running task can finish.
                    if let Some(task) = task_id.clone() {
                        let frame = json!({
                            "header": {"action": "finish-task", "task_id": task, "streaming": "duplex"},
                            "payload": {"input": {}},
                        });
                        if let Err(error) = send_json(&mut writer, &frame).await {
                            break Err(error);
                        }
                        deadline = Some(tokio::time::Instant::now() + TTS_FINISH_WAIT);
                    }
                }
            },
            frame = reader.next() => match frame {
                None | Some(Ok(Message::Close(_))) => break Ok(()),
                Some(Ok(Message::Binary(bytes))) => {
                    let _ = events.send(TtsEvent::Audio(bytes.to_vec()));
                }
                Some(Ok(Message::Text(text))) => {
                    let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                        continue;
                    };
                    match tts_frame(&value, &secrets) {
                        Some(TtsFrame::Finished) => {
                            let _ = events.send(TtsEvent::Finished);
                            // The task ended; the socket stays for the next.
                            task_id = None;
                            deadline = None;
                        }
                        Some(TtsFrame::Failed(error)) => break Err(error),
                        Some(TtsFrame::Started) | None => {}
                        Some(TtsFrame::SentenceStarted { index, text }) => {
                            let _ = events.send(TtsEvent::SentenceStarted { index, text });
                        }
                        Some(TtsFrame::SentenceEnded { index, text, characters }) => {
                            let _ = events.send(TtsEvent::SentenceEnded { index, text, characters });
                        }
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => {}
                Some(Err(error)) => break Err(ws_error(error)),
            },
            _ = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)), if deadline.is_some() => break Ok(()),
        }
    };
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, writer.close()).await;
    if let Err(error) = outcome {
        let _ = events.send(TtsEvent::Error(error));
    }
    closed.store(true, Ordering::SeqCst);
    let _ = events.send(TtsEvent::Closed);
}

/// One Provider frame of a session, mapped onto the shared vocabulary.
#[derive(Debug)]
enum SttFrame {
    SpeechStarted,
    SpeechStopped,
    Partial(String),
    Final(String),
    ItemFailed(ModelError),
    Finished,
    Failed(ModelError),
}

/// Maps one transcription frame; `None` is a frame the caller has no event for.
fn stt_frame(value: &Value, secrets: &SecretSet) -> Option<SttFrame> {
    let kind = value.get("type").and_then(Value::as_str)?;
    let text = |key: &str| value.get(key).and_then(Value::as_str);
    if kind == "error" {
        return Some(SttFrame::Failed(stream_error(value, secrets)));
    }
    if kind.ends_with(".failed") && (kind.contains("transcription") || kind.contains("transcript"))
    {
        return Some(SttFrame::ItemFailed(stream_error(value, secrets)));
    }
    if kind == "session.finished" {
        return Some(SttFrame::Finished);
    }
    if kind.ends_with("speech_started") {
        return Some(SttFrame::SpeechStarted);
    }
    if kind.ends_with("speech_stopped") {
        return Some(SttFrame::SpeechStopped);
    }
    if !kind.contains("transcription") && !kind.contains("transcript") {
        return None;
    }
    if kind.ends_with(".completed") || kind.ends_with(".done") {
        return text("transcript")
            .or_else(|| text("text"))
            .map(str::to_owned)
            .map(SttFrame::Final);
    }
    if kind.ends_with(".text") {
        // DashScope splits the current text into a stable part and a part it
        // is still revising; the utterance so far is both.
        let stable = text("text").unwrap_or_default();
        let revising = text("stash").unwrap_or_default();
        return (!stable.is_empty() || !revising.is_empty())
            .then(|| SttFrame::Partial(format!("{stable}{revising}")));
    }
    if kind.ends_with(".delta") {
        return text("delta")
            .or_else(|| text("text"))
            .map(str::to_owned)
            .map(SttFrame::Partial);
    }
    None
}

/// One Provider frame of a CosyVoice task, mapped onto the shared vocabulary.
#[derive(Debug)]
enum TtsFrame {
    Started,
    SentenceStarted {
        index: u32,
        text: String,
    },
    SentenceEnded {
        index: u32,
        text: String,
        characters: Option<u64>,
    },
    Finished,
    Failed(ModelError),
}

fn tts_frame(value: &Value, secrets: &SecretSet) -> Option<TtsFrame> {
    let event = value.pointer("/header/event").and_then(Value::as_str)?;
    match event {
        "task-started" => Some(TtsFrame::Started),
        "task-finished" => Some(TtsFrame::Finished),
        "task-failed" => Some(TtsFrame::Failed(stream_error(value, secrets))),
        // The Provider reports each sentence it synthesizes; the audio of a
        // `sentence-synthesis` event is the binary frame that follows it.
        "result-generated" => sentence_frame(value),
        _ => None,
    }
}

/// The `result-generated` event a caller has an event for: the begin and the
/// end of a sentence, which the Provider numbers from 0.
///
/// A sentence's text sits next to its `sentence` object or inside it, and
/// only its end may report the task's cumulative character usage.
fn sentence_frame(value: &Value) -> Option<TtsFrame> {
    let field = |pointer: &str| value.pointer(pointer);
    let index = field("/payload/output/sentence/index")
        .and_then(Value::as_u64)
        .and_then(|index| u32::try_from(index).ok())?;
    let text = || {
        field("/payload/output/original_text")
            .or_else(|| field("/payload/output/sentence/original_text"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    match field("/payload/output/type").and_then(Value::as_str)? {
        "sentence-begin" => Some(TtsFrame::SentenceStarted {
            index,
            text: text(),
        }),
        "sentence-end" => Some(TtsFrame::SentenceEnded {
            index,
            text: text(),
            characters: field("/payload/usage/characters").and_then(Value::as_u64),
        }),
        _ => None,
    }
}

/// The failure a Provider reported inside a stream, scrubbed of the credential.
fn stream_error(value: &Value, secrets: &SecretSet) -> ModelError {
    let message = [
        "/error/message",
        "/error/code",
        "/error/type",
        "/header/error_message",
        "/header/error_code",
        "/payload/output/message",
    ]
    .into_iter()
    .filter_map(|pointer| value.pointer(pointer).and_then(Value::as_str))
    .find(|text| !text.is_empty())
    .unwrap_or("the Provider reported an error")
    .to_owned();
    ModelError::ProviderStream {
        message: secrets.scrub_text(&truncate_detail(&message)),
        usage: Usage::default(),
        reported_cost_micro_usd: None,
        retryable: false,
    }
}

/// Writes one JSON frame and flushes it, so the Provider reads it now.
async fn send_json<S>(writer: &mut S, frame: &Value) -> Result<(), ModelError>
where
    S: Sink<Message, Error = WsError> + Unpin,
{
    writer
        .send(Message::text(frame.to_string()))
        .await
        .map_err(ws_error)?;
    writer.flush().await.map_err(ws_error)
}

/// Resamples 16 kHz mono PCM16 to 24 kHz by linear interpolation that carries
/// its position across chunk boundaries.
#[derive(Default)]
struct Resampler16To24 {
    /// Input samples not yet consumed past, indexed from `start`.
    pending: Vec<i16>,
    /// The absolute input index of `pending[0]`.
    start: u64,
    /// The absolute index the next output sample takes.
    out: u64,
    /// The trailing byte of an odd-length chunk, completed by the next one.
    odd: Option<u8>,
}

impl Resampler16To24 {
    /// Appends 16 kHz bytes and returns every 24 kHz sample they complete.
    fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.pending.extend(samples(bytes, &mut self.odd));
        // Output `n` reads input position `2n / 3`.
        let next = (self.out * 2 / 3).saturating_sub(self.start) as usize;
        let consumed = next.min(self.pending.len());
        self.pending.drain(..consumed);
        self.start += consumed as u64;
        let mut out = Vec::new();
        while let Some(value) = self.next_sample() {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }

    /// The next output sample, once both inputs it interpolates have arrived.
    fn next_sample(&mut self) -> Option<i16> {
        let position = self.out * 2;
        let index = (position / 3).checked_sub(self.start)? as usize;
        let low = *self.pending.get(index)?;
        let third = position % 3;
        let value = if third == 0 {
            low
        } else {
            let high = *self.pending.get(index + 1)?;
            interpolate(low, high, third)
        };
        self.out += 1;
        Some(value)
    }
}

/// Decodes PCM16 little-endian bytes, completing an odd trailing byte from
/// the previous chunk and keeping this chunk's own for the next.
fn samples(bytes: &[u8], odd: &mut Option<u8>) -> Vec<i16> {
    let mut bytes = bytes;
    let mut samples = Vec::with_capacity(bytes.len() / 2 + 1);
    if let Some(low) = odd.take() {
        match bytes.split_first() {
            Some((&high, rest)) => {
                samples.push(i16::from_le_bytes([low, high]));
                bytes = rest;
            }
            None => *odd = Some(low),
        }
    }
    if bytes.len() % 2 == 1 {
        *odd = Some(bytes[bytes.len() - 1]);
    }
    let (pairs, _) = bytes.as_chunks::<2>();
    samples.extend(pairs.iter().map(|pair| i16::from_le_bytes(*pair)));
    samples
}

/// The sample `third` of the way (in thirds) from `low` to `high`, rounded
/// half away from zero.
fn interpolate(low: i16, high: i16, third: u64) -> i16 {
    let span = (high as i32 - low as i32) * third as i32;
    let rounded = if span >= 0 {
        (span + 1) / 3
    } else {
        -((-span + 1) / 3)
    };
    (low as i32 + rounded).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// A failed WebSocket exchange, in the shared vocabulary.
fn ws_error(error: WsError) -> ModelError {
    match error {
        WsError::Io(inner) => io_error(&inner),
        WsError::Http(response) => http_error(response.status()),
        WsError::ConnectionClosed | WsError::AlreadyClosed => closed_error(),
        other => ModelError::Transport {
            kind: TransportKind::Other,
            detail: truncate_detail(&other.to_string()),
        },
    }
}

/// A realtime connection the Provider closed before the exchange finished.
fn closed_error() -> ModelError {
    ModelError::Transport {
        kind: TransportKind::Stream,
        detail: "the Provider closed the realtime connection".to_owned(),
    }
}

/// A realtime exchange that outlived its deadline.
fn timeout_error(detail: &str) -> ModelError {
    ModelError::Transport {
        kind: TransportKind::Timeout,
        detail: detail.to_owned(),
    }
}

/// A handshake that outlived [`HANDSHAKE_TIMEOUT`].
fn handshake_timeout() -> ModelError {
    timeout_error("the realtime handshake timed out")
}

/// A handshake the Provider refused, in the shared vocabulary.
fn http_error(status: StatusCode) -> ModelError {
    map_status(status, None, http_status_detail(status), String::new())
}

/// A failed socket or DNS exchange, in the shared vocabulary.
fn io_error(error: &std::io::Error) -> ModelError {
    let mut causes = vec![error.to_string()];
    causes.extend(crate::transport_causes(error));
    ModelError::Transport {
        kind: classify_transport(error.kind() == std::io::ErrorKind::TimedOut, &causes),
        detail: truncate_detail(&causes.join(": ")),
    }
}

/// A failed DNS resolution: a policy refusal keeps its own kind, and any
/// other cause reads like the transport failure it is.
fn boxed_error(error: &(dyn std::error::Error + 'static)) -> ModelError {
    if error
        .downcast_ref::<neha_net::net::OutboundPolicyError>()
        .is_some()
    {
        return ModelError::Transport {
            kind: TransportKind::Policy,
            detail: "the Provider address resolved to a non-public address blocked by the deployment's outbound policy".to_owned(),
        };
    }
    if let Some(inner) = error.downcast_ref::<std::io::Error>() {
        return io_error(inner);
    }
    ModelError::Transport {
        kind: TransportKind::Dns,
        detail: truncate_detail(&error.to_string()),
    }
}

/// The failure of an address the outbound policy refuses.
fn policy_refusal() -> ModelError {
    ModelError::Transport {
        kind: TransportKind::Policy,
        detail: "the Provider address is not allowed by the deployment's outbound policy"
            .to_owned(),
    }
}

/// The failure of an address that is not a URL the client can reach.
fn invalid_url() -> ModelError {
    ModelError::Transport {
        kind: TransportKind::Policy,
        detail: "the Provider address is not a valid URL".to_owned(),
    }
}

#[cfg(test)]
mod tests;
