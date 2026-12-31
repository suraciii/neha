//! Realtime speech over WebSockets: transcription in, synthesis out.
//!
//! Four transcription dialects turn a live 16 kHz PCM stream into partial and
//! final transcripts: OpenAI Realtime Transcription, DashScope Qwen3-ASR
//! Realtime, Deepgram Nova (`/v1/listen`), and Deepgram Flux (`/v2/listen`).
//! DashScope CosyVoice turns text into a stream of 24 kHz PCM; a
//! synthesis session keeps its socket across tasks, so text queued after one
//! task finished starts the next on the same connection. Each session owns
//! one socket and a background task that speaks the wire protocol, so a
//! caller only pushes audio or text and reads shared events. A session never
//! retries: a failed connection or task comes back as an error, and the
//! caller falls back to the batch endpoints. The transport itself — egress
//! policy, handshake headers, frame encoding, errors, and resampling — is
//! shared with the realtime dialog session in [`super::ws`].

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use neha::redact::SecretSet;
use neha::surface::ProviderProtocol;
use neha::usage::ProviderScope;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::error::Error as WsError;

use super::ws::{
    CLOSE_TIMEOUT, Endpoint, Resampler16To24, Socket, bearer, closed_error, parse_base,
    push_segment, scrub_set, send_json, stream_error, timeout_error, ws_error,
};
use super::{ModelClient, ModelError, request_error};

/// How long a finished transcription session waits for the transcript of the
/// utterance it committed before it closes on its own.
const FINAL_WAIT: Duration = Duration::from_secs(5);
/// How long a finished synthesis task waits for the Provider to say the audio
/// is complete before it closes on its own; a long sentence takes a while.
const TTS_FINISH_WAIT: Duration = Duration::from_secs(30);
/// How long a CosyVoice task may take to confirm `task-started` after its
/// `run-task` request.
const TASK_START_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a Deepgram stream may stay idle before a `KeepAlive` is sent.
const DEEPGRAM_KEEPALIVE: Duration = Duration::from_secs(3);
/// How long a Deepgram Flux stream may stay idle before a WebSocket Ping is
/// sent; Flux v2 rejects the v1 JSON `KeepAlive` control.
const FLUX_PING: Duration = Duration::from_secs(20);
/// How many 16 kHz PCM16 audio chunks may wait in the STT command queue
/// before `send_pcm16` drops overflow (~5-10 seconds at 20-40 ms frames).
const STT_AUDIO_QUEUE_CAPACITY: usize = 256;
/// Reserved STT command slots kept for `Commit` and `Finish` so audio bursts
/// cannot starve turn boundaries or session shutdown.
const STT_CONTROL_RESERVE: usize = 8;
/// Reserved STT command slot dedicated to single-shot `Finish` so repeated
/// `Commit` calls cannot starve session shutdown.
const STT_FINISH_RESERVE: usize = 1;
/// How many STT events may buffer for the caller before the socket reader
/// applies backpressure.
const STT_EVENT_QUEUE_CAPACITY: usize = 256;
/// How many CosyVoice text chunks may wait in the command queue before
/// `send_text` drops overflow.
const TTS_TEXT_QUEUE_CAPACITY: usize = 256;
/// Reserved CosyVoice command slots kept for `Finish` so text bursts cannot
/// starve task completion.
const TTS_CONTROL_RESERVE: usize = 8;
/// How many CosyVoice events (including 24 kHz PCM16 audio frames) may buffer
/// for the caller before the socket reader applies backpressure.
const TTS_EVENT_QUEUE_CAPACITY: usize = 256;

/// The realtime transcription protocol a Model speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SttDialect {
    /// OpenAI Realtime Transcription, which reads 24 kHz `pcm16`.
    OpenAi,
    /// DashScope Qwen3-ASR Realtime, which reads 16 kHz `pcm`.
    DashScopeQwen,
    /// Deepgram Nova streaming (`/v1/listen`), which reads raw 16 kHz PCM.
    DeepgramNova,
    /// Deepgram Flux conversational STT (`/v2/listen`), which reads raw 16 kHz
    /// PCM and reports turns through `TurnInfo`.
    DeepgramFlux,
}

impl From<neha::model::StreamingTranscribeKind> for SttDialect {
    fn from(kind: neha::model::StreamingTranscribeKind) -> Self {
        match kind {
            neha::model::StreamingTranscribeKind::OpenAiRealtime => Self::OpenAi,
            neha::model::StreamingTranscribeKind::DashScopeQwenRealtime => Self::DashScopeQwen,
            neha::model::StreamingTranscribeKind::DeepgramNova => Self::DeepgramNova,
            neha::model::StreamingTranscribeKind::DeepgramFlux => Self::DeepgramFlux,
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
    commands: mpsc::Sender<SttCommand>,
    events: mpsc::Receiver<SttEvent>,
    closed: Arc<AtomicBool>,
    finished: AtomicBool,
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
    /// Returns `false` when the session ended or its bounded audio queue is
    /// full, dropping the chunk without adding it to the uncommitted duration.
    pub fn send_pcm16(&self, pcm16le_16k: &[u8]) -> bool {
        if self.is_closed() {
            return false;
        }
        if self.commands.capacity() <= STT_CONTROL_RESERVE {
            tracing::warn!(
                target: "neha::model",
                event = "model.realtime_stt_audio_queue_full",
                "the realtime transcription audio queue is full; dropping PCM16 frame"
            );
            return false;
        }
        match self
            .commands
            .try_send(SttCommand::Audio(pcm16le_16k.to_vec()))
        {
            Ok(()) => {
                self.uncommitted
                    .fetch_add(pcm16le_16k.len() as u64, Ordering::SeqCst);
                true
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    target: "neha::model",
                    event = "model.realtime_stt_audio_queue_full",
                    "the realtime transcription audio queue is full; dropping PCM16 frame"
                );
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.closed.store(true, Ordering::SeqCst);
                false
            }
        }
    }

    /// Ends the utterance in progress; the Provider answers it with a
    /// [`SttEvent::Final`].
    ///
    /// Leaves the single dedicated `Finish` slot untouched and preserves
    /// uncommitted audio bytes if the command queue is full.
    pub fn commit(&self) {
        if self.is_closed() {
            return;
        }
        if self.commands.capacity() <= STT_FINISH_RESERVE {
            tracing::warn!(
                target: "neha::model",
                event = "model.realtime_stt_command_queue_full",
                "the realtime transcription command queue is full; dropping commit"
            );
            return;
        }
        let bytes = self.uncommitted.swap(0, Ordering::SeqCst);
        match self.commands.try_send(SttCommand::Commit {
            milliseconds: bytes / 32,
        }) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.uncommitted.fetch_add(bytes, Ordering::SeqCst);
                tracing::warn!(
                    target: "neha::model",
                    event = "model.realtime_stt_command_queue_full",
                    "the realtime transcription command queue is full; dropping commit"
                );
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.closed.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Ends the session once the Provider transcribed the committed utterance.
    ///
    /// Single-shot: at most one `Finish` is queued into the reserved shutdown
    /// slot, even if earlier audio and commits saturated the rest of the queue.
    pub fn finish(&self) {
        if !self.finished.swap(true, Ordering::SeqCst) {
            self.queue(SttCommand::Finish);
        }
    }

    /// The session's events, oldest first.
    pub fn events(&mut self) -> &mut mpsc::Receiver<SttEvent> {
        &mut self.events
    }

    /// Whether the session ended, so later audio is dropped.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn queue(&self, command: SttCommand) {
        match self.commands.try_send(command) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    target: "neha::model",
                    event = "model.realtime_stt_command_queue_full",
                    "the realtime transcription command queue is full; dropping control command"
                );
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.closed.store(true, Ordering::SeqCst);
            }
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
    commands: mpsc::Sender<TtsCommand>,
    events: mpsc::Receiver<TtsEvent>,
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
    /// socket before it is sent; queued texts keep their order. Returns
    /// `false` when the session ended or its bounded command queue is full.
    pub fn send_text(&self, text: &str) -> bool {
        if self.is_closed() {
            return false;
        }
        if self.commands.capacity() <= TTS_CONTROL_RESERVE {
            tracing::warn!(
                target: "neha::model",
                event = "model.cosyvoice_command_queue_full",
                "the CosyVoice command queue is full; dropping text chunk"
            );
            return false;
        }
        match self.commands.try_send(TtsCommand::Text(text.to_owned())) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    target: "neha::model",
                    event = "model.cosyvoice_command_queue_full",
                    "the CosyVoice command queue is full; dropping text chunk"
                );
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.closed.store(true, Ordering::SeqCst);
                false
            }
        }
    }

    /// Ends the task; the Provider answers with [`TtsEvent::Finished`] once
    /// the audio is complete, and the session stays open for the next text.
    /// With no task running, the request is ignored.
    pub fn finish(&self) {
        self.queue(TtsCommand::Finish);
    }

    /// The session's events, oldest first.
    pub fn events(&mut self) -> &mut mpsc::Receiver<TtsEvent> {
        &mut self.events
    }

    /// Whether the session ended, so later text is dropped.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn queue(&self, command: TtsCommand) {
        match self.commands.try_send(command) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    target: "neha::model",
                    event = "model.cosyvoice_command_queue_full",
                    "the CosyVoice command queue is full; dropping control command"
                );
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.closed.store(true, Ordering::SeqCst);
            }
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
            SttDialect::OpenAi => Some(json!({
                "type": "transcription_session.update",
                "session": {
                    "input_audio_format": "pcm16",
                    "input_audio_transcription": transcription_settings(
                        Some(request.model),
                        request.language,
                    ),
                    "turn_detection": turn_detection,
                },
            })),
            SttDialect::DashScopeQwen => Some(json!({
                "type": "session.update",
                "session": {
                    "input_audio_format": "pcm",
                    "sample_rate": 16000,
                    "input_audio_transcription": transcription_settings(None, request.language),
                    "turn_detection": turn_detection,
                },
            })),
            // Deepgram configures the stream in the socket URL and starts
            // transcribing raw binary audio as soon as the socket opens.
            SttDialect::DeepgramNova | SttDialect::DeepgramFlux => None,
        };
        if let Some(session) = session {
            send_json(&mut socket, &with_event_id(request.dialect, session)).await?;
        }
        tracing::debug!(
            target: "neha::model",
            event = "model.realtime_stt_opened",
            provider = %request.provider,
            model = %request.model,
            dialect = ?request.dialect,
            "the realtime transcription session is configured"
        );
        let (commands, queued) = mpsc::channel(STT_AUDIO_QUEUE_CAPACITY + STT_CONTROL_RESERVE);
        let (events, received) = mpsc::channel(STT_EVENT_QUEUE_CAPACITY);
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
            finished: AtomicBool::new(false),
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
        let (commands, queued) = mpsc::channel(TTS_TEXT_QUEUE_CAPACITY + TTS_CONTROL_RESERVE);
        let (events, received) = mpsc::channel(TTS_EVENT_QUEUE_CAPACITY);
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
}

/// The address and headers of a realtime transcription session.
fn stt_endpoint(request: &RealtimeSttRequest<'_>) -> Result<Endpoint, ModelError> {
    let mut url = parse_base(request.base_url)?;
    let mut headers = match request.dialect {
        SttDialect::DeepgramNova | SttDialect::DeepgramFlux => token_auth(request.api_key)?,
        SttDialect::OpenAi | SttDialect::DashScopeQwen => bearer(request.api_key)?,
    };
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
        SttDialect::DeepgramNova => {
            deepgram_segment(&mut url, "v1", "listen");
            let mut query = url.query_pairs_mut();
            query.append_pair("model", request.model);
            query.append_pair("encoding", "linear16");
            query.append_pair("sample_rate", "16000");
            query.append_pair("channels", "1");
            query.append_pair("interim_results", "true");
            query.append_pair("punctuate", "true");
            query.append_pair("smart_format", "true");
            if let Some(language) = request.language {
                query.append_pair("language", language);
            }
            if request.turn_detection.is_some() {
                query.append_pair("vad_events", "true");
                query.append_pair("utterance_end_ms", "1000");
                query.append_pair("endpointing", "300");
            } else {
                // Manual dictation ends a turn only on Finalize/CloseStream.
                query.append_pair("endpointing", "false");
            }
        }
        SttDialect::DeepgramFlux => {
            deepgram_segment(&mut url, "v2", "listen");
            let mut query = url.query_pairs_mut();
            query.append_pair("model", request.model);
            query.append_pair("encoding", "linear16");
            query.append_pair("sample_rate", "16000");
            if request.turn_detection.is_some() {
                query.append_pair("eot_threshold", "0.7");
                query.append_pair("eot_timeout_ms", "5000");
            } else {
                // Manual dictation suppresses model end-of-turn; ForceEndTurn
                // ends the turn instead.
                query.append_pair("eot_threshold", "1.0");
                query.append_pair("eot_timeout_ms", "30000");
            }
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

/// Points the URL at a DashScope WebSocket endpoint, which lives under
/// `/api-ws/v1` on the base's host; a base that already names that prefix
/// keeps its own path.
pub(super) fn dashscope_segment(url: &mut reqwest::Url, segment: &str) {
    let base = if url.path().contains("/api-ws/v1") {
        url.path().trim_end_matches('/')
    } else {
        "/api-ws/v1"
    };
    url.set_path(&format!("{base}/{segment}"));
}

/// Points the URL at Deepgram's `/<version>/<segment>` endpoint, keeping any
/// path prefix. Only a trailing API-version segment (such as a configured
/// `/v1` base) is replaced, and a base that already names `/listen` does not
/// get the segment appended twice.
fn deepgram_segment(url: &mut reqwest::Url, version: &str, segment: &str) {
    let mut parts: Vec<String> = url
        .path()
        .trim_matches('/')
        .split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect();
    if parts.last().is_some_and(|part| part == segment) {
        parts.pop();
    }
    match parts.last_mut() {
        Some(part) if part == "v1" || part == "v2" => *part = version.to_owned(),
        _ => parts.push(version.to_owned()),
    }
    parts.push(segment.to_owned());
    url.set_path(&format!("/{}", parts.join("/")));
}

/// The `Authorization: Token <key>` header Deepgram expects; an empty key
/// attaches none.
fn token_auth(api_key: &str) -> Result<Vec<(&'static str, String)>, ModelError> {
    let key = api_key.trim();
    if key.is_empty() {
        return Ok(Vec::new());
    }
    let value = format!("Token {key}");
    if tokio_tungstenite::tungstenite::http::HeaderValue::from_str(&value).is_err() {
        return Err(request_error(
            "the Provider credential cannot be sent as an Authorization header",
        ));
    }
    Ok(vec![("authorization", value)])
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
        // Deepgram configures VAD and endpointing in the socket query string
        // and carries no session update.
        (SttDialect::DeepgramNova | SttDialect::DeepgramFlux, _) => Value::Null,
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
    mut commands: mpsc::Receiver<SttCommand>,
    events: mpsc::Sender<SttEvent>,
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
    // Deepgram keeps an idle stream alive with a JSON `KeepAlive`; only its
    // dialect arms this deadline.
    let mut keepalive_deadline = (dialect == SttDialect::DeepgramNova)
        .then(|| tokio::time::Instant::now() + DEEPGRAM_KEEPALIVE);
    // Flux v2 has no JSON KeepAlive; a WebSocket Ping keeps an idle
    // connection alive instead.
    let mut flux_ping_deadline =
        (dialect == SttDialect::DeepgramFlux).then(|| tokio::time::Instant::now() + FLUX_PING);
    // The command that ended a run of queued audio while it was coalesced.
    let mut held: Option<SttCommand> = None;
    // Deepgram's finalized window segments of the utterance in progress.
    let mut deepgram_turn = DeepgramTurn::default();
    // The last Flux partial, so repeated Updates do not reach the caller.
    let mut last_flux_partial: Option<String> = None;
    let outcome = if events.send(SttEvent::Ready).await.is_err() {
        Ok(())
    } else {
        loop {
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
                        let deepgram_binary =
                            matches!(dialect, SttDialect::DeepgramNova | SttDialect::DeepgramFlux);
                        let deepgram_empty = deepgram_binary && audio.is_empty();
                        let sent = if deepgram_empty {
                            // Deepgram receives raw binary audio; never a frame
                            // with no bytes.
                            Ok(())
                        } else {
                            match dialect {
                            SttDialect::OpenAi => {
                                let payload = STANDARD.encode(resampler.push(&audio));
                                let frame = with_event_id(
                                    dialect,
                                    json!({"type": "input_audio_buffer.append", "audio": payload}),
                                );
                                send_json(&mut writer, &frame).await
                            }
                            SttDialect::DashScopeQwen => {
                                let payload = STANDARD.encode(&audio);
                                let frame = with_event_id(
                                    dialect,
                                    json!({"type": "input_audio_buffer.append", "audio": payload}),
                                );
                                send_json(&mut writer, &frame).await
                            }
                            // Deepgram reads raw 16 kHz PCM16LE binary frames.
                            SttDialect::DeepgramNova | SttDialect::DeepgramFlux => {
                                send_message(&mut writer, Message::binary(audio)).await
                            }
                            }
                        };
                        if let Err(error) = sent {
                            break Err(error);
                        }
                        if dialect == SttDialect::DeepgramNova && !deepgram_empty {
                            keepalive_deadline =
                                Some(tokio::time::Instant::now() + DEEPGRAM_KEEPALIVE);
                        }
                        if dialect == SttDialect::DeepgramFlux && !deepgram_empty {
                            flux_ping_deadline = Some(tokio::time::Instant::now() + FLUX_PING);
                        }
                    }
                    Some(SttCommand::Commit { milliseconds }) => {
                        committed.push_back(milliseconds);
                        uncommitted_bytes = 0;
                        if let Err(error) = commit(&mut writer, dialect).await {
                            break Err(error);
                        }
                        if dialect == SttDialect::DeepgramNova {
                            keepalive_deadline =
                                Some(tokio::time::Instant::now() + DEEPGRAM_KEEPALIVE);
                        }
                        if dialect == SttDialect::DeepgramFlux {
                            flux_ping_deadline = Some(tokio::time::Instant::now() + FLUX_PING);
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
                            // Deepgram ends the stream after flushing its final
                            // transcripts; the socket closes or sends CloseStream.
                            SttDialect::DeepgramNova | SttDialect::DeepgramFlux => {
                                send_json(&mut writer, &json!({"type": "CloseStream"})).await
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
                        keepalive_deadline = None;
                        flux_ping_deadline = None;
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
                                if dialect == SttDialect::DeepgramFlux {
                                    last_flux_partial = None;
                                }
                                if vad {
                                    speech_starts.push_back(vad_audio_bytes);
                                }
                                if events.send(SttEvent::SpeechStarted).await.is_err() {
                                    break Ok(());
                                }
                            }
                            Some(SttFrame::SpeechStopped) => {
                                if events.send(SttEvent::SpeechStopped).await.is_err() {
                                    break Ok(());
                                }
                            }
                            Some(SttFrame::Partial(text)) => {
                                let duplicate = dialect == SttDialect::DeepgramFlux
                                    && last_flux_partial.as_deref() == Some(text.as_str());
                                if !duplicate {
                                    if dialect == SttDialect::DeepgramFlux {
                                        last_flux_partial = Some(text.clone());
                                    }
                                    if events.send(SttEvent::Partial(text)).await.is_err() {
                                        break Ok(());
                                    }
                                }
                            }
                            Some(SttFrame::Final(text)) => {
                                if dialect == SttDialect::DeepgramFlux {
                                    last_flux_partial = None;
                                }
                                let duration_ms = final_duration(
                                    vad,
                                    &mut committed,
                                    &mut since_final_bytes,
                                    &mut speech_starts,
                                    vad_audio_bytes,
                                );
                                if events
                                    .send(SttEvent::Final { text, duration_ms })
                                    .await
                                    .is_err()
                                {
                                    break Ok(());
                                }
                                if close_after_final {
                                    break Ok(());
                                }
                            }
                            Some(SttFrame::Deepgram(result)) => {
                                if result.speech_final || result.from_finalize {
                                    let text = deepgram_turn.finish(&result.text);
                                    let duration_ms = final_duration(
                                        vad,
                                        &mut committed,
                                        &mut since_final_bytes,
                                        &mut speech_starts,
                                        vad_audio_bytes,
                                    );
                                    if events
                                        .send(SttEvent::Final { text, duration_ms })
                                        .await
                                        .is_err()
                                    {
                                        break Ok(());
                                    }
                                    if close_after_final {
                                        break Ok(());
                                    }
                                } else if result.is_final {
                                    let before = deepgram_turn.text.len();
                                    deepgram_turn.append(&result.text);
                                    if deepgram_turn.text.len() > before
                                        && events
                                            .send(SttEvent::Partial(deepgram_turn.text.clone()))
                                            .await
                                            .is_err()
                                    {
                                        break Ok(());
                                    }
                                } else {
                                    let partial = deepgram_turn.partial(&result.text);
                                    if !partial.is_empty()
                                        && events.send(SttEvent::Partial(partial)).await.is_err()
                                    {
                                        break Ok(());
                                    }
                                }
                            }
                            Some(SttFrame::DeepgramUtteranceEnd) => {
                                if !deepgram_turn.text.is_empty() {
                                    let text = deepgram_turn.finish("");
                                    let duration_ms = final_duration(
                                        vad,
                                        &mut committed,
                                        &mut since_final_bytes,
                                        &mut speech_starts,
                                        vad_audio_bytes,
                                    );
                                    if events
                                        .send(SttEvent::Final { text, duration_ms })
                                        .await
                                        .is_err()
                                        || events.send(SttEvent::SpeechStopped).await.is_err()
                                    {
                                        break Ok(());
                                    }
                                    if close_after_final {
                                        break Ok(());
                                    }
                                } else {
                                    // An empty UtteranceEnd leaves no Final to
                                    // consume its speech start; drop the orphan so
                                    // the next Final is not measured from this
                                    // silence.
                                    let _ = speech_starts.pop_front();
                                    if events.send(SttEvent::SpeechStopped).await.is_err() {
                                        break Ok(());
                                    }
                                }
                            }
                            Some(SttFrame::ItemFailed(error)) => {
                                if vad {
                                    // One item failed; the session and its next
                                    // utterance continue, so no Error/Closed.
                                    speech_starts.pop_front();
                                    if events.send(SttEvent::ItemFailed).await.is_err() {
                                        break Ok(());
                                    }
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
                _ = tokio::time::sleep_until(keepalive_deadline.unwrap_or_else(tokio::time::Instant::now)), if keepalive_deadline.is_some() => {
                    if let Err(error) = send_json(&mut writer, &json!({"type": "KeepAlive"})).await {
                        break Err(error);
                    }
                    keepalive_deadline = Some(tokio::time::Instant::now() + DEEPGRAM_KEEPALIVE);
                },
                _ = tokio::time::sleep_until(flux_ping_deadline.unwrap_or_else(tokio::time::Instant::now)), if flux_ping_deadline.is_some() => {
                    if let Err(error) = send_message(&mut writer, Message::Ping(Default::default())).await {
                        break Err(error);
                    }
                    flux_ping_deadline = Some(tokio::time::Instant::now() + FLUX_PING);
                },
                _ = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)), if deadline.is_some() => break Ok(()),
            }
        }
    };
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, writer.close()).await;
    closed.store(true, Ordering::SeqCst);
    if let Err(error) = outcome {
        let _ = events.send(SttEvent::Error(error)).await;
    }
    let _ = events.send(SttEvent::Closed).await;
}

/// Writes the commit that ends the utterance in progress.
async fn commit<S>(writer: &mut S, dialect: SttDialect) -> Result<(), ModelError>
where
    S: Sink<Message, Error = WsError> + Unpin,
{
    match dialect {
        SttDialect::DeepgramNova => send_json(writer, &json!({"type": "Finalize"})).await,
        SttDialect::DeepgramFlux => send_json(writer, &json!({"type": "ForceEndTurn"})).await,
        SttDialect::OpenAi | SttDialect::DashScopeQwen => {
            send_json(
                writer,
                &with_event_id(dialect, json!({"type": "input_audio_buffer.commit"})),
            )
            .await
        }
    }
}

/// Consumes the duration one finished utterance reports: the audio between
/// VAD speech markers, or the committed / since-final audio in manual mode.
fn final_duration(
    vad: bool,
    committed: &mut VecDeque<u64>,
    since_final_bytes: &mut u64,
    speech_starts: &mut VecDeque<u64>,
    vad_audio_bytes: u64,
) -> Option<u64> {
    if vad {
        speech_starts
            .pop_front()
            .map(|start| vad_audio_bytes.saturating_sub(start) / 32)
    } else {
        let duration = committed.pop_front().or(Some(*since_final_bytes / 32));
        *since_final_bytes = 0;
        duration
    }
}

/// Writes one WebSocket message and flushes it.
async fn send_message<S>(writer: &mut S, message: Message) -> Result<(), ModelError>
where
    S: Sink<Message, Error = WsError> + Unpin,
{
    writer.send(message).await.map_err(ws_error)?;
    writer.flush().await.map_err(ws_error)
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
    mut commands: mpsc::Receiver<TtsCommand>,
    events: mpsc::Sender<TtsEvent>,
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
                    if events.send(TtsEvent::Audio(bytes.to_vec())).await.is_err() {
                        break Ok(());
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                        continue;
                    };
                    match tts_frame(&value, &secrets) {
                        Some(TtsFrame::Finished) => {
                            if events.send(TtsEvent::Finished).await.is_err() {
                                break Ok(());
                            }
                            // The task ended; the socket stays for the next.
                            task_id = None;
                            deadline = None;
                        }
                        Some(TtsFrame::Failed(error)) => break Err(error),
                        Some(TtsFrame::Started) | None => {}
                        Some(TtsFrame::SentenceStarted { index, text }) => {
                            if events
                                .send(TtsEvent::SentenceStarted { index, text })
                                .await
                                .is_err()
                            {
                                break Ok(());
                            }
                        }
                        Some(TtsFrame::SentenceEnded { index, text, characters }) => {
                            if events
                                .send(TtsEvent::SentenceEnded {
                                    index,
                                    text,
                                    characters,
                                })
                                .await
                                .is_err()
                            {
                                break Ok(());
                            }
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
    closed.store(true, Ordering::SeqCst);
    if let Err(error) = outcome {
        let _ = events.send(TtsEvent::Error(error)).await;
    }
    let _ = events.send(TtsEvent::Closed).await;
}

/// One Provider frame of a session, mapped onto the shared vocabulary.
#[derive(Debug)]
enum SttFrame {
    SpeechStarted,
    SpeechStopped,
    Partial(String),
    Final(String),
    /// One Deepgram `Results` frame, accumulated into the turn by the task.
    Deepgram(DeepgramResult),
    /// Deepgram's `UtteranceEnd` marker: flushes any accumulated finalized
    /// segments before announcing speech stopped.
    DeepgramUtteranceEnd,
    ItemFailed(ModelError),
    Finished,
    Failed(ModelError),
}

/// One Deepgram `Results` frame: its transcript and the three flags that say
/// whether it is a final window, ends the speech turn, or answers Finalize.
#[derive(Debug, PartialEq, Eq)]
struct DeepgramResult {
    text: String,
    is_final: bool,
    speech_final: bool,
    from_finalize: bool,
}

/// Accumulates Deepgram's finalized window segments into one turn transcript.
#[derive(Default)]
struct DeepgramTurn {
    text: String,
}

impl DeepgramTurn {
    /// Joins one finalized segment onto the turn with a single space.
    fn append(&mut self, segment: &str) {
        let segment = segment.trim();
        if segment.is_empty() {
            return;
        }
        if !self.text.is_empty() {
            self.text.push(' ');
        }
        self.text.push_str(segment);
    }

    /// The partial text of the turn in progress: finalized segments plus the
    /// current interim window.
    fn partial(&self, interim: &str) -> String {
        let interim = interim.trim();
        if interim.is_empty() {
            return self.text.clone();
        }
        if self.text.is_empty() {
            return interim.to_owned();
        }
        format!("{} {interim}", self.text)
    }

    /// Ends the turn with `segment`, returning the full transcript and
    /// clearing the accumulator.
    fn finish(&mut self, segment: &str) -> String {
        self.append(segment);
        std::mem::take(&mut self.text)
    }
}

/// Maps one transcription frame; `None` is a frame the caller has no event for.
fn stt_frame(value: &Value, secrets: &SecretSet) -> Option<SttFrame> {
    let kind = value.get("type").and_then(Value::as_str)?;
    let text = |key: &str| value.get(key).and_then(Value::as_str);
    match kind {
        "Results" => return deepgram_results(value),
        "TurnInfo" => return flux_turn_info(value),
        "Connected" => return None,
        "FatalError" => return Some(SttFrame::Failed(deepgram_error(value, secrets))),
        "Warning" => return flux_warning(value),
        "SpeechStarted" => return Some(SttFrame::SpeechStarted),
        "UtteranceEnd" => return Some(SttFrame::DeepgramUtteranceEnd),
        "Error" => return Some(SttFrame::Failed(deepgram_error(value, secrets))),
        "CloseStream" => return Some(SttFrame::Finished),
        "Metadata" => return None,
        _ => {}
    }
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

/// Maps one Deepgram Flux `TurnInfo` frame. Only `EndOfTurn` finishes the
/// turn; eager end-of-turn predictions can be resumed and stay partial.
fn flux_turn_info(value: &Value) -> Option<SttFrame> {
    let event = value.get("event").and_then(Value::as_str)?;
    let transcript = value
        .get("transcript")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match event {
        "StartOfTurn" => Some(SttFrame::SpeechStarted),
        "Update" | "EagerEndOfTurn" | "TurnResumed" => {
            (!transcript.trim().is_empty()).then(|| SttFrame::Partial(transcript.to_owned()))
        }
        "EndOfTurn" => Some(SttFrame::Final(transcript.to_owned())),
        _ => None,
    }
}

/// A `ForceEndTurn` sent with no active turn is answered with this Warning
/// instead of `EndOfTurn`; it still ends the manual turn with an empty final.
/// Other warnings are informational and carry no transcript event.
fn flux_warning(value: &Value) -> Option<SttFrame> {
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/error/code").and_then(Value::as_str))
        .unwrap_or_default();
    if code == "FORCE_END_TURN_NO_ACTIVE_TURN" {
        return Some(SttFrame::Final(String::new()));
    }
    tracing::debug!(
        target: "neha::model",
        event = "model.deepgram_flux_warning",
        code,
        "ignoring a Deepgram Flux warning"
    );
    None
}

/// Maps one Deepgram `Results` frame. `is_final` only closes a window segment;
/// the task accumulates segments until `speech_final` or `from_finalize` ends
/// the turn. An empty transcript is kept because a final empty result still
/// releases the utterance.
fn deepgram_results(value: &Value) -> Option<SttFrame> {
    let transcript = value
        .pointer("/channel/alternatives/0/transcript")
        .and_then(Value::as_str)?;
    Some(SttFrame::Deepgram(DeepgramResult {
        text: transcript.to_owned(),
        is_final: value
            .get("is_final")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        speech_final: value
            .get("speech_final")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        from_finalize: value
            .get("from_finalize")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }))
}

/// The failure a Deepgram `Error` frame reported, scrubbed of the credential.
fn deepgram_error(value: &Value, secrets: &SecretSet) -> ModelError {
    let message = [
        "/description",
        "/message",
        "/code",
        "/error/description",
        "/error/message",
        "/error/code",
        "/error",
    ]
    .into_iter()
    .filter_map(|pointer| value.pointer(pointer).and_then(Value::as_str))
    .find(|text| !text.is_empty())
    .unwrap_or("the Provider reported an error")
    .to_owned();
    ModelError::ProviderStream {
        message: secrets.scrub_text(&crate::truncate_detail(&message)),
        usage: neha::usage::Usage::default(),
        reported_cost_micro_usd: None,
        retryable: false,
    }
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

#[cfg(test)]
mod tests;
