//! Lightweight streaming dictation for one utterance: `GET /api/voice/dictate`.
//!
//! One socket carries one dictation: a JSON `Start`, raw 16 kHz mono Int16LE
//! PCM frames, then `Finish` or `Cancel`. When the selected speech-to-text
//! Model supports Realtime STT, a manual realtime session carries the live
//! partials and the final; otherwise (or when the live session refuses or
//! fails) the accumulated PCM is encoded as WAV and sent through the same
//! HTTP transcription path as the batch endpoint. Every transcription reply
//! from the Provider writes exactly one transcription ledger row.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{State, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::Response;
use futures_util::{SinkExt as _, StreamExt as _};
use neha::billing::ReservationGuard;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::model::{SpeechRole, streaming_transcribe_kind};
use neha::usage::Usage;
use neha_model_client::{
    ModelError, RealtimeSttRequest, RealtimeSttSession, SttDialect, SttEvent, TranscribeReply,
};
use neha_record::billing::RunUsageMeter;
use neha_space_api::voice::{VoiceDictateClientFrame, VoiceDictateServerFrame};
use tokio::sync::{OwnedMutexGuard, broadcast, mpsc};
use tokio::task::AbortHandle;

use super::sessions::revocation_ends;
use super::voice::{
    DictationPlan, TranscribeHints, context_terms_prompt, parse_language_hint, polish_if_requested,
    recent_context_terms, reserve_transcribe_attempt, resolve_dictation_plan,
    transcribe_dictation_http, usage_meter,
};
use super::{AcceptedSocket, ApiError, Authed, SCREEN_WRITE_LIMIT, SpaceServer};
use crate::identity::Session as Credential;

/// The largest WebSocket message accepted, matching the voice conversation
/// socket's per-frame cap. Accumulated PCM stays bounded by the 130-second
/// cap below.
const MAX_DICTATE_MESSAGE_BYTES: usize = 256 * 1024;

/// How long a dictation socket may sit before receiving its `Start` frame.
const START_WAIT: Duration = Duration::from_secs(10);

/// The longest wall time one dictation may remain recording (130 seconds of
/// audio plus a small buffer).
const MAX_RECORDING_WALL_TIME: Duration = Duration::from_secs(150);

/// Bytes of 16 kHz mono 16-bit PCM per millisecond.
const PCM16_BYTES_PER_MS: usize = 32;

/// The longest one dictation recording: 130 seconds.
const MAX_DICTATE_AUDIO_MS: u64 = 130_000;

/// The most PCM one dictation may accumulate (130 seconds of 16 kHz PCM16).
/// This is the effective utterance bound: it is well below the HTTP
/// endpoint's 25 MiB ceiling, which the WebSocket frame limit above bounds
/// for any single frame.
const MAX_DICTATE_PCM_BYTES: usize = MAX_DICTATE_AUDIO_MS as usize * PCM16_BYTES_PER_MS;

/// How long a committed realtime transcription may wait for its Final before
/// the accumulated recording goes to the HTTP endpoint instead.
const FINAL_WAIT: Duration = Duration::from_secs(5);

/// Events the socket loop receives from its realtime and HTTP tasks.
enum DictateEvent {
    SttOpened {
        generation: u64,
        result: Result<RealtimeSttSession, ModelError>,
    },
    Stt {
        generation: u64,
        event: SttEvent,
    },
    Finalized {
        generation: u64,
        outcome: FinalizeOutcome,
    },
}

/// The result of one HTTP/WAV transcription task.
enum FinalizeOutcome {
    Final {
        text: String,
        raw_text: String,
        polished: bool,
    },
    Empty,
    Error(ApiError),
}

/// Which state one dictation socket is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    AwaitingStart,
    Recording,
    FinalizingStreaming,
    FinalizingHttp,
}

/// One wakeup of the socket loop.
enum Tick {
    Stopping,
    Revoked(bool),
    Event(Option<DictateEvent>),
    Message(Option<Result<Message, axum::Error>>),
    Deadline,
}

/// Background tasks owned by one dictation socket; dropping the handler
/// aborts all of them and releases any reservation they hold.
#[derive(Default)]
struct DictateTasks {
    stt_open: Option<AbortHandle>,
    stt_forward: Option<AbortHandle>,
    finalize: Option<AbortHandle>,
}

impl DictateTasks {
    fn abort_all(&mut self) {
        if let Some(handle) = self.stt_open.take() {
            handle.abort();
        }
        if let Some(handle) = self.stt_forward.take() {
            handle.abort();
        }
        if let Some(handle) = self.finalize.take() {
            handle.abort();
        }
    }
}

impl Drop for DictateTasks {
    fn drop(&mut self) {
        self.abort_all();
    }
}

/// One dictation socket's admitted utterance and live tasks.
struct Dictation {
    server: Arc<SpaceServer>,
    socket: WebSocket,
    account: Id,
    credential: Credential,
    events_tx: mpsc::UnboundedSender<DictateEvent>,
    events_rx: mpsc::UnboundedReceiver<DictateEvent>,
    revocations: broadcast::Receiver<Id>,
    stopping: broadcast::Receiver<()>,
    tasks: DictateTasks,
    in_flight: Option<OwnedMutexGuard<()>>,
    phase: Phase,
    active_target: Option<super::voice::Target>,
    http_target: Option<super::voice::Target>,
    language: Option<String>,
    chat: Option<Id>,
    polish: bool,
    context_terms: Vec<String>,
    prompt: Option<String>,
    pcm: Vec<u8>,
    /// Non-silent PCM received before the live session opened; forwarded
    /// once it opens, matching the post-handshake silent-frame filtering.
    pending_stt_audio: Vec<u8>,
    /// Finalized transcript segments that arrived while Recording (a streaming
    /// Provider may finish one turn early, e.g. Deepgram Flux >30 s or
    /// ForceEndTurn ending an already-ended turn). Finish merges them with
    /// the closing segment so earlier words are never lost.
    committed_segments: Vec<String>,
    meter: Option<RunUsageMeter>,
    reservation: Option<ReservationGuard>,
    stt_session: Option<RealtimeSttSession>,
    /// Whether this dictation has attempted transcription (a live session
    /// opened or an HTTP finalize request was launched). Terminal failures
    /// after that are not client-recoverable.
    transcription_attempted: bool,
    /// Whether the client has finished the recording. Any refusal after
    /// Finish is terminal and must not invite a second POST of the audio.
    finish_requested: bool,
    generation: u64,
    finalize_generation: u64,
    deadline: Option<Instant>,
}

/// Upgrades one authenticated `GET /api/voice/dictate` request.
pub(super) async fn dictate(
    Authed {
        account,
        session: credential,
    }: Authed,
    State(server): State<Arc<SpaceServer>>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let live_socket = Arc::new(AcceptedSocket::enter(Arc::clone(&server)));
    let failed_upgrade = Arc::clone(&live_socket);
    Ok(super::socket::limit_frames(ws, MAX_DICTATE_MESSAGE_BYTES)
        .on_failed_upgrade(move |_| drop(failed_upgrade))
        .on_upgrade(move |socket| {
            let live_socket = Arc::clone(&live_socket);
            async move {
                crate::commands::command_root(
                    Dictation::new(server, socket, account.id, credential).run(),
                )
                .await;
                drop(live_socket);
            }
        }))
}

impl Dictation {
    fn new(
        server: Arc<SpaceServer>,
        socket: WebSocket,
        account: Id,
        credential: Credential,
    ) -> Self {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let revocations = server.revocations.subscribe();
        let stopping = server.subscribe_stopping();
        Self {
            server,
            socket,
            account,
            credential,
            events_tx,
            events_rx,
            revocations,
            stopping,
            tasks: DictateTasks::default(),
            in_flight: None,
            phase: Phase::AwaitingStart,
            active_target: None,
            http_target: None,
            language: None,
            chat: None,
            polish: false,
            context_terms: Vec::new(),
            prompt: None,
            pcm: Vec::new(),
            pending_stt_audio: Vec::new(),
            committed_segments: Vec::new(),
            meter: None,
            reservation: None,
            stt_session: None,
            transcription_attempted: false,
            finish_requested: false,
            generation: 0,
            finalize_generation: 0,
            deadline: Some(Instant::now() + START_WAIT),
        }
    }

    async fn run(mut self) {
        let live = self
            .server
            .session_is_live_with_source(self.account, &self.credential)
            .await
            .unwrap_or(false);
        if !live {
            self.send_error(ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "this session was removed",
            ))
            .await;
            return;
        }
        if self.server.is_closed() {
            self.send_error(ApiError::unavailable("the Space is stopping; try again"))
                .await;
            return;
        }

        loop {
            let deadline = self.deadline;
            let tick = tokio::select! {
                biased;
                _ = self.stopping.recv() => Tick::Stopping,
                revoked = self.revocations.recv() => Tick::Revoked(
                    revocation_ends(&self.server, self.account, &self.credential, revoked).await
                ),
                event = self.events_rx.recv() => Tick::Event(event),
                message = self.socket.next() => Tick::Message(message),
                _ = wait_until(deadline), if deadline.is_some() => Tick::Deadline,
            };
            match tick {
                Tick::Stopping => {
                    self.send_error(ApiError::unavailable("the Space is stopping; try again"))
                        .await;
                    return;
                }
                Tick::Revoked(true) => {
                    self.send_error(ApiError::new(
                        StatusCode::UNAUTHORIZED,
                        ErrorCode::Unauthorized,
                        "this session was removed",
                    ))
                    .await;
                    return;
                }
                Tick::Revoked(false) => {}
                Tick::Event(Some(event)) => {
                    if self.handle_event(event).await {
                        return;
                    }
                }
                Tick::Event(None) => return,
                Tick::Message(Some(Ok(Message::Text(text)))) => {
                    if self.handle_text(text.as_str()).await {
                        return;
                    }
                }
                Tick::Message(Some(Ok(Message::Binary(bytes)))) => {
                    if self.handle_audio(&bytes).await {
                        return;
                    }
                }
                Tick::Message(Some(Ok(Message::Close(_)))) | Tick::Message(None) => return,
                Tick::Message(Some(Err(_))) => return,
                Tick::Message(Some(Ok(_))) => {}
                Tick::Deadline => match self.phase {
                    Phase::AwaitingStart => {
                        self.send_error(ApiError::invalid_argument(
                            "the dictation did not start in time",
                        ))
                        .await;
                        return;
                    }
                    Phase::Recording => {
                        self.send_error_with_fallback(
                            ApiError::invalid_argument("the recording is longer than 130 seconds"),
                            true,
                        )
                        .await;
                        return;
                    }
                    Phase::FinalizingStreaming => {
                        if !self.committed_segments.is_empty() {
                            tracing::info!(
                                target: "neha::voice",
                                event = "voice.dictate.stt_fallback",
                                "a committed realtime dictation timed out; returning its finalized segments"
                            );
                            self.drop_realtime();
                            self.finish_streaming_final(String::new(), None).await;
                            return;
                        }
                        tracing::info!(
                            target: "neha::voice",
                            event = "voice.dictate.stt_fallback",
                            "a committed realtime dictation session timed out; the recording endpoint serves"
                        );
                        self.drop_realtime();
                        if self.start_http_finalize().await {
                            return;
                        }
                    }
                    Phase::FinalizingHttp => {}
                },
            }
        }
    }

    async fn handle_text(&mut self, text: &str) -> bool {
        let frame = match serde_json::from_str::<VoiceDictateClientFrame>(text) {
            Ok(frame) => frame,
            Err(_) => {
                self.send_error(ApiError::invalid_argument(
                    "the dictation frame is not valid JSON or is not understood",
                ))
                .await;
                return true;
            }
        };
        if matches!(frame, VoiceDictateClientFrame::Ping) {
            let _ = self.send_frame(VoiceDictateServerFrame::Pong).await;
            return false;
        }
        match (self.phase, frame) {
            (
                Phase::AwaitingStart,
                VoiceDictateClientFrame::Start {
                    stt_provider,
                    stt_model,
                    language,
                    chat,
                    polish,
                },
            ) => {
                self.handle_start(stt_provider, stt_model, language, chat, polish)
                    .await
            }
            (Phase::AwaitingStart, VoiceDictateClientFrame::Finish)
            | (Phase::AwaitingStart, VoiceDictateClientFrame::Cancel) => {
                self.send_error(ApiError::invalid_argument("the dictation has not started"))
                    .await;
                true
            }
            (Phase::Recording, VoiceDictateClientFrame::Finish) => self.handle_finish().await,
            (
                Phase::Recording | Phase::FinalizingStreaming | Phase::FinalizingHttp,
                VoiceDictateClientFrame::Cancel,
            ) => {
                self.cancel().await;
                true
            }
            (Phase::Recording, VoiceDictateClientFrame::Start { .. }) => {
                self.send_error(ApiError::invalid_argument(
                    "a dictation is already in progress",
                ))
                .await;
                true
            }
            (
                Phase::FinalizingStreaming | Phase::FinalizingHttp,
                VoiceDictateClientFrame::Start { .. },
            ) => {
                self.send_error(ApiError::invalid_argument(
                    "the dictation is already finishing",
                ))
                .await;
                true
            }
            (
                Phase::FinalizingStreaming | Phase::FinalizingHttp,
                VoiceDictateClientFrame::Finish,
            ) => false,
            (_, VoiceDictateClientFrame::Ping) => false,
        }
    }

    async fn handle_start(
        &mut self,
        stt_provider: Option<Id>,
        stt_model: Option<Id>,
        language: Option<String>,
        chat: Option<Id>,
        polish: bool,
    ) -> bool {
        let language = match parse_language_hint(language.as_deref()) {
            Ok(language) => language,
            Err(error) => {
                self.send_error(error).await;
                return true;
            }
        };
        let admission = {
            let context = self.server.command_context();
            crate::commands::admit_write_gate(&context, self.account, true).await
        };
        if let Err(error) = admission {
            self.send_error(error).await;
            return true;
        }
        let DictationPlan {
            target,
            streaming,
            http_target,
        } = match resolve_dictation_plan(&self.server, self.account, stt_provider, stt_model).await
        {
            Ok(plan) => plan,
            Err(error) => {
                self.send_error(error).await;
                return true;
            }
        };
        let lock = self.server.voice_lock(self.account);
        let Ok(in_flight) = lock.try_lock_owned() else {
            self.send_error(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::RateLimited,
                "a voice transcription is already in progress; wait for it to finish",
            ))
            .await;
            return true;
        };
        let meter = usage_meter(&self.server, self.account, &target, SpeechRole::Transcribe);
        let reservation = match reserve_transcribe_attempt(&meter, &target).await {
            Ok(reservation) => reservation,
            Err(error) => {
                drop(in_flight);
                self.send_error(error).await;
                return true;
            }
        };
        let context_terms = recent_context_terms(&self.server, self.account, chat).await;
        let prompt = context_terms_prompt(&context_terms);
        let stt_name = target.model_name.clone();
        let dialect = streaming
            .then(|| streaming_transcribe_kind(&target.model_name))
            .flatten();
        let task_language = language.clone();

        self.in_flight = Some(in_flight);
        self.active_target = Some(target.clone());
        self.http_target = http_target;
        self.language = language;
        self.chat = chat;
        self.polish = polish;
        self.context_terms = context_terms;
        self.prompt = prompt;
        self.meter = Some(meter);
        self.reservation = reservation;
        self.committed_segments.clear();
        self.phase = Phase::Recording;
        self.deadline = Some(Instant::now() + MAX_RECORDING_WALL_TIME);
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;

        if !self
            .send_frame(VoiceDictateServerFrame::Ready {
                stt: Some(stt_name),
                streaming,
            })
            .await
        {
            return true;
        }
        if let Some(kind) = dialect {
            let provider = target.provider_id.to_string();
            let server = Arc::clone(&self.server);
            let events = self.events_tx.clone();
            let task = tokio::spawn(async move {
                let request = RealtimeSttRequest {
                    base_url: &target.base_url,
                    api_key: &target.api_key,
                    model: &target.model_name,
                    provider: &provider,
                    provider_scope: target.scope,
                    protocol: target.protocol,
                    dialect: SttDialect::from(kind),
                    language: task_language.as_deref(),
                    turn_detection: None,
                };
                let result = server.model.connect_realtime_stt(request).await;
                let _ = events.send(DictateEvent::SttOpened { generation, result });
            });
            self.tasks.stt_open = Some(task.abort_handle());
        }
        false
    }

    async fn handle_finish(&mut self) -> bool {
        self.finish_requested = true;
        if self.pcm.is_empty() || !self.pcm.iter().any(|byte| *byte != 0) {
            if !self.committed_segments.is_empty() {
                self.drop_realtime();
                self.finish_streaming_final(String::new(), None).await;
                return true;
            }
            self.drop_realtime();
            self.reservation = None;
            self.meter = None;
            self.in_flight = None;
            let _ = self.send_frame(VoiceDictateServerFrame::Empty).await;
            self.close_socket().await;
            return true;
        }
        let session_open = self
            .stt_session
            .as_ref()
            .is_some_and(|session| !session.is_closed());
        if session_open {
            if let Some(session) = self.stt_session.as_ref() {
                session.commit();
            }
            self.phase = Phase::FinalizingStreaming;
            self.deadline = Some(Instant::now() + FINAL_WAIT);
            return false;
        }
        self.drop_realtime();
        if self.http_target.is_some() {
            // The HTTP endpoint transcribes the whole recording, so its text
            // already covers any segment the live session finalized early.
            self.committed_segments.clear();
            return self.start_http_finalize().await;
        }
        if !self.committed_segments.is_empty() {
            // The live session already ended after finalizing earlier words;
            // return them instead of a second transcription or an error.
            self.finish_streaming_final(String::new(), None).await;
            return true;
        }
        self.start_http_finalize().await
    }

    async fn handle_audio(&mut self, bytes: &[u8]) -> bool {
        match self.phase {
            Phase::AwaitingStart => {
                self.send_error(ApiError::invalid_argument(
                    "audio arrived before the dictation started",
                ))
                .await;
                true
            }
            Phase::Recording => {
                if bytes.is_empty() {
                    return false;
                }
                let total = self.pcm.len().saturating_add(bytes.len());
                if total > MAX_DICTATE_PCM_BYTES {
                    // The socket's 130-second cap is a streaming limit, not a
                    // rejection of the recording itself: the HTTP endpoint
                    // can still transcribe the retained Blob, so let the
                    // client finish its take and fall back once.
                    self.send_error_with_fallback(
                        ApiError::invalid_argument("the recording is longer than 130 seconds"),
                        true,
                    )
                    .await;
                    return true;
                }
                self.pcm.extend_from_slice(bytes);
                if bytes.iter().any(|byte| *byte != 0) {
                    if let Some(session) = self.stt_session.as_ref() {
                        session.send_pcm16(bytes);
                    } else if self.tasks.stt_open.is_some() {
                        self.pending_stt_audio.extend_from_slice(bytes);
                    }
                }
                false
            }
            Phase::FinalizingStreaming | Phase::FinalizingHttp => false,
        }
    }

    async fn handle_event(&mut self, event: DictateEvent) -> bool {
        match event {
            DictateEvent::SttOpened { generation, result } => {
                if generation != self.generation || self.phase != Phase::Recording {
                    return false;
                }
                self.tasks.stt_open = None;
                match result {
                    Ok(mut session) => {
                        self.transcription_attempted = true;
                        if !self.pending_stt_audio.is_empty() {
                            session.send_pcm16(&self.pending_stt_audio);
                            self.pending_stt_audio.clear();
                        }
                        let mut receiver =
                            std::mem::replace(session.events(), mpsc::unbounded_channel().1);
                        let events = self.events_tx.clone();
                        let forward_generation = self.generation;
                        let task = tokio::spawn(async move {
                            while let Some(event) = receiver.recv().await {
                                if events
                                    .send(DictateEvent::Stt {
                                        generation: forward_generation,
                                        event,
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        });
                        self.tasks.stt_forward = Some(task.abort_handle());
                        self.stt_session = Some(session);
                    }
                    Err(error) => {
                        self.pending_stt_audio.clear();
                        tracing::info!(
                            target: "neha::voice",
                            event = "voice.dictate.stt_fallback",
                            error_kind = error.transport_kind().unwrap_or("upstream"),
                            "a realtime dictation session did not open; the recording endpoint serves"
                        );
                        if self.http_target.is_none() {
                            return self.handle_realtime_failure().await;
                        }
                    }
                }
                false
            }
            DictateEvent::Stt { generation, event } => {
                if generation != self.generation || self.stt_session.is_none() {
                    return false;
                }
                match event {
                    SttEvent::Ready
                    | SttEvent::SpeechStarted
                    | SttEvent::SpeechStopped
                    | SttEvent::ItemFailed => false,
                    SttEvent::Partial(text) => {
                        if self.phase == Phase::Recording {
                            let text = join_dictation_segments(
                                &self.committed_segments,
                                Some(text.as_str()),
                            );
                            let _ = self
                                .send_frame(VoiceDictateServerFrame::Partial { text })
                                .await;
                        }
                        false
                    }
                    SttEvent::Final { text, duration_ms } => match self.phase {
                        Phase::Recording => {
                            let trimmed = text.trim();
                            if trimmed.is_empty() {
                                return false;
                            }
                            self.committed_segments.push(trimmed.to_owned());
                            let preview = join_dictation_segments(&self.committed_segments, None);
                            let _ = self
                                .send_frame(VoiceDictateServerFrame::Partial { text: preview })
                                .await;
                            false
                        }
                        Phase::FinalizingStreaming => {
                            self.finish_streaming_final(text, duration_ms).await;
                            true
                        }
                        Phase::AwaitingStart | Phase::FinalizingHttp => false,
                    },
                    SttEvent::Error(error) => {
                        tracing::warn!(
                            target: "neha::voice",
                            event = "voice.dictate.stt_fallback",
                            error_kind = error.transport_kind().unwrap_or("upstream"),
                            "a realtime dictation session failed; the recording endpoint serves"
                        );
                        self.handle_realtime_failure().await
                    }
                    SttEvent::Closed => {
                        tracing::info!(
                            target: "neha::voice",
                            event = "voice.dictate.stt_fallback",
                            "a realtime dictation session closed; the recording endpoint serves"
                        );
                        self.handle_realtime_failure().await
                    }
                }
            }
            DictateEvent::Finalized {
                generation,
                outcome,
            } => {
                if generation != self.finalize_generation || self.phase != Phase::FinalizingHttp {
                    return false;
                }
                self.tasks.finalize = None;
                self.in_flight = None;
                match outcome {
                    FinalizeOutcome::Final {
                        text,
                        raw_text,
                        polished,
                    } => {
                        let _ = self
                            .send_frame(VoiceDictateServerFrame::Final {
                                text,
                                raw_text,
                                polished,
                            })
                            .await;
                        self.close_socket().await;
                    }
                    FinalizeOutcome::Empty => {
                        let _ = self.send_frame(VoiceDictateServerFrame::Empty).await;
                        self.close_socket().await;
                    }
                    FinalizeOutcome::Error(error) => self.send_error(error).await,
                }
                true
            }
        }
    }

    async fn handle_realtime_failure(&mut self) -> bool {
        let was_finalizing = self.phase == Phase::FinalizingStreaming;
        let was_recording = self.phase == Phase::Recording;
        self.drop_realtime();
        if was_finalizing {
            if !self.committed_segments.is_empty() && self.http_target.is_none() {
                // The live turn already gave finalized words; a failed
                // closing commit (e.g. Flux FORCE_END_TURN_NO_ACTIVE_TURN)
                // must return them rather than fall back or fail.
                self.finish_streaming_final(String::new(), None).await;
                return true;
            }
            if self.http_target.is_some() {
                // The HTTP endpoint transcribes the whole recording, so its
                // text already covers any segment finalized early.
                self.committed_segments.clear();
            }
            self.start_http_finalize().await
        } else if was_recording && self.http_target.is_none() {
            // A live-only Model has no recording endpoint to fall back to;
            // tell the listener now instead of recording 130 s for nothing.
            // Earlier finalized segments are only a prefix of what was said,
            // so do not silently return them as the whole dictation.
            self.send_error_with_fallback(
                ApiError::unavailable("the speech-to-text Provider did not answer; try again"),
                true,
            )
            .await;
            true
        } else {
            false
        }
    }

    async fn finish_streaming_final(&mut self, text: String, duration_ms: Option<u64>) {
        if let Some(session) = self.stt_session.take() {
            session.finish();
        }
        if let Some(handle) = self.tasks.stt_forward.take() {
            handle.abort();
        }
        if let Some(handle) = self.tasks.stt_open.take() {
            handle.abort();
        }
        self.generation = self.generation.wrapping_add(1);
        self.deadline = None;
        let Some(meter) = self.meter.take() else {
            self.send_error(ApiError::internal(
                "the dictation billing state is unavailable",
            ))
            .await;
            return;
        };
        let reservation = self.reservation.take();
        let measured_ms = (self.pcm.len() / PCM16_BYTES_PER_MS) as u64;
        // When earlier segments finalized mid-recording, the closing Final's
        // duration covers only the final segment; bill the full recorded audio.
        let billed_ms = if !self.committed_segments.is_empty() {
            measured_ms
        } else {
            duration_ms.filter(|ms| *ms > 0).unwrap_or(measured_ms)
        };
        meter
            .record_transcription_attempt(0, Usage::default(), billed_ms, None)
            .await;
        drop(reservation);
        let raw_text = join_dictation_segments(&self.committed_segments, Some(text.as_str()));
        if raw_text.is_empty() {
            self.in_flight = None;
            let _ = self.send_frame(VoiceDictateServerFrame::Empty).await;
            self.close_socket().await;
            return;
        }
        let (text, polished) = polish_if_requested(
            &self.server,
            self.account,
            self.chat,
            &raw_text,
            self.polish,
            &self.context_terms,
        )
        .await;
        self.in_flight = None;
        let _ = self
            .send_frame(VoiceDictateServerFrame::Final {
                text,
                raw_text,
                polished,
            })
            .await;
        self.close_socket().await;
    }

    /// Sends the accumulated PCM through the HTTP/WAV transcription path.
    ///
    /// Returns `true` when an error terminated the socket; otherwise the
    /// HTTP task reports through [`DictateEvent::Finalized`].
    async fn start_http_finalize(&mut self) -> bool {
        let Some(target) = self.http_target.clone() else {
            self.send_error(ApiError::unavailable(
                "the speech-to-text Provider did not answer; try again",
            ))
            .await;
            return true;
        };
        let target_changed = self.active_target.as_ref().is_none_or(|active| {
            active.provider_id != target.provider_id
                || active.model_id != target.model_id
                || active.scope != target.scope
        });
        if target_changed {
            self.reservation = None;
            self.meter = None;
            let meter = usage_meter(&self.server, self.account, &target, SpeechRole::Transcribe);
            let reservation = match reserve_transcribe_attempt(&meter, &target).await {
                Ok(reservation) => reservation,
                Err(error) => {
                    self.send_error(error).await;
                    return true;
                }
            };
            self.active_target = Some(target.clone());
            self.meter = Some(meter);
            self.reservation = reservation;
        }
        let Some(meter) = self.meter.take() else {
            self.send_error(ApiError::internal(
                "the dictation billing state is unavailable",
            ))
            .await;
            return true;
        };
        let reservation = self.reservation.take();
        let wav = encode_wav(&self.pcm);
        let measured_ms = (self.pcm.len() / PCM16_BYTES_PER_MS) as u64;
        self.transcription_attempted = true;
        self.finalize_generation = self.finalize_generation.wrapping_add(1);
        let generation = self.finalize_generation;
        self.phase = Phase::FinalizingHttp;
        self.deadline = None;
        let server = Arc::clone(&self.server);
        let language = self.language.clone();
        let prompt = self.prompt.clone();
        let chat = self.chat;
        let polish = self.polish;
        let context_terms = self.context_terms.clone();
        let events = self.events_tx.clone();
        let acting = self.account;
        let task = tokio::spawn(async move {
            let mut reservation = reservation;
            let hints = TranscribeHints {
                language: language.as_deref(),
                prompt: prompt.as_deref(),
            };
            let outcome =
                match transcribe_dictation_http(&server, &target, "audio/wav", &wav, false, hints)
                    .await
                {
                    Err(error) => FinalizeOutcome::Error(error),
                    Ok(reply) => {
                        let TranscribeReply {
                            text,
                            usage,
                            audio_milliseconds,
                            ..
                        } = reply;
                        let billed_ms = audio_milliseconds.unwrap_or(measured_ms);
                        meter
                            .record_transcription_attempt(0, usage, billed_ms, None)
                            .await;
                        drop(reservation.take());
                        let raw_text = text.trim().to_owned();
                        if raw_text.is_empty() {
                            FinalizeOutcome::Empty
                        } else {
                            let (text, polished) = polish_if_requested(
                                &server,
                                acting,
                                chat,
                                &raw_text,
                                polish,
                                &context_terms,
                            )
                            .await;
                            FinalizeOutcome::Final {
                                text,
                                raw_text,
                                polished,
                            }
                        }
                    }
                };
            drop(reservation);
            let _ = events.send(DictateEvent::Finalized {
                generation,
                outcome,
            });
        });
        self.tasks.finalize = Some(task.abort_handle());
        false
    }

    fn drop_realtime(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(handle) = self.tasks.stt_open.take() {
            handle.abort();
        }
        if let Some(handle) = self.tasks.stt_forward.take() {
            handle.abort();
        }
        self.stt_session = None;
        self.pending_stt_audio.clear();
        if self.phase == Phase::FinalizingStreaming {
            self.deadline = None;
        }
    }

    async fn cancel(&mut self) {
        self.drop_realtime();
        self.tasks.abort_all();
        self.reservation = None;
        self.meter = None;
        self.in_flight = None;
        self.close_socket().await;
    }

    async fn send_error(&mut self, error: ApiError) {
        self.send_error_with_fallback(error, false).await;
    }

    async fn send_error_with_fallback(&mut self, error: ApiError, client_may_fallback: bool) {
        self.drop_realtime();
        self.tasks.abort_all();
        self.reservation = None;
        self.meter = None;
        self.in_flight = None;
        let code = error.code();
        // A caller-supplied fallback override is for socket-only limits
        // (the 130 s streaming cap) whose retained recording the HTTP
        // endpoint can still transcribe. Otherwise, once Finish was
        // requested, or a live session opened or an HTTP finalize request
        // left the Space, a terminal failure must not invite the client to
        // POST the same recording again (that would call the Provider
        // twice). Only admission refusals before any transcription attempt
        // stay recoverable so the client may fall back to the HTTP endpoint.
        let recoverable = client_may_fallback
            || (!(self.transcription_attempted || self.finish_requested)
                && matches!(
                    code,
                    ErrorCode::RateLimited | ErrorCode::Quota | ErrorCode::Unavailable
                ));
        let _ = self
            .send_frame(VoiceDictateServerFrame::Error {
                code: code.as_str().to_owned(),
                message: error.message().to_owned(),
                recoverable,
            })
            .await;
        self.close_socket().await;
    }

    async fn send_frame(&mut self, frame: VoiceDictateServerFrame) -> bool {
        let Ok(text) = serde_json::to_string(&frame) else {
            return false;
        };
        tokio::time::timeout(
            SCREEN_WRITE_LIMIT,
            self.socket.send(Message::Text(text.into())),
        )
        .await
        .is_ok_and(|result| result.is_ok())
    }

    async fn close_socket(&mut self) {
        let _ = tokio::time::timeout(SCREEN_WRITE_LIMIT, self.socket.close()).await;
    }
}

/// Waits until one absolute phase deadline, or forever when none is
/// armed. A `select!` arm only polls this while a deadline exists.
async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => {
            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// Wraps 16 kHz mono PCM16LE bytes in a RIFF/WAVE container.
fn encode_wav(pcm: &[u8]) -> Vec<u8> {
    let bytes = u32::try_from(pcm.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&16_000_u32.to_le_bytes());
    out.extend_from_slice(&(16_000_u32 * 2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&bytes.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// Joins finalized dictation segments into one transcript.
///
/// Latin words need a space between them; CJK segments concatenate without
/// one. Provider boundary whitespace is trimmed.
fn join_dictation_segments(committed: &[String], last: Option<&str>) -> String {
    let mut out = String::new();
    for part in committed.iter().map(String::as_str).chain(last) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let (Some(previous), Some(next)) = (out.chars().last(), part.chars().next())
            && needs_dictation_space(previous, next)
        {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

/// Whether two transcript boundary characters need a separating space.
fn needs_dictation_space(previous: char, next: char) -> bool {
    !(is_cjk(previous) && is_cjk(next)) && !previous.is_whitespace() && !next.is_whitespace()
}

/// Whether a character belongs to a script written without word spaces.
fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff
    )
}

#[cfg(test)]
mod tests {
    use super::{encode_wav, join_dictation_segments};

    #[test]
    fn wav_header_describes_16khz_mono_pcm() {
        let pcm = [1_u8, 2, 3, 4];
        let wav = encode_wav(&pcm);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 4);
        assert_eq!(&wav[44..], &pcm);
    }

    #[test]
    fn finalized_segments_join_with_language_aware_spacing() {
        let committed = vec!["first part".to_owned(), " second part ".to_owned()];
        assert_eq!(
            join_dictation_segments(&committed, Some("tail")),
            "first part second part tail"
        );
        assert_eq!(
            join_dictation_segments(&committed, Some("  ")),
            "first part second part"
        );
        assert_eq!(join_dictation_segments(&[], Some("only")), "only");
        let chinese = vec!["你好".to_owned(), "世界".to_owned()];
        assert_eq!(
            join_dictation_segments(&chinese, Some("再见")),
            "你好世界再见"
        );
    }
}
