//! Realtime voice conversations through the real server, with scripted
//! transcription, chat, and speech Providers on one fake upstream.
//!
//! Every test drives the real `/api/voice/session` socket: speech goes up as
//! PCM frames, the listener's words land as an ordinary Message, the Bot's
//! reply comes back as sentences of audio, and the ledger records each call.
//! The fake upstream answers HTTP and WebSocket on one address, so a Model
//! may be told to stream, to fail, and to fall back without a second Provider.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State as AxumState};
use axum::http::StatusCode;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use neha::surface::{
    GroupCreate, MessageSend, ModelDeclaration, ModelOverrides, ProviderAdd, ProviderProtocol,
    SpaceQuotaDefaultSet,
};
use neha::usage::{ModelPricing, RealtimePricing, UsageCallKind};
use neha_record::billing::UsageRecordRow;
use neha_space::test_support::expiry::{Clock as _, ManualClock};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Request;
use tokio_tungstenite::tungstenite::http::Response as HttpResponse;

use super::*;

// ---------------------------------------------------------------------------
// The fake upstream
// ---------------------------------------------------------------------------

/// One recording the speech-to-text endpoint received.
#[derive(Clone, Debug)]
struct RecordedStt {
    content_type: Option<String>,
    body: Vec<u8>,
}

/// One sentence the speech endpoint was asked to speak.
#[derive(Clone, Debug)]
struct RecordedTts {
    input: String,
    model: String,
    voice: Option<String>,
    format: String,
    cartesia_version: Option<String>,
}

/// A reply the chat Model streams, one `data:` frame per chunk; the chunk at
/// `hold_at` waits for the test.
#[derive(Clone, Default)]
struct ChatScript {
    chunks: Vec<String>,
    hold_at: Option<usize>,
    hold: Option<(Arc<Notify>, Arc<Notify>)>,
}

/// What the realtime transcription endpoint says for an utterance.
#[derive(Clone, Default)]
struct RealtimeScript {
    partial: String,
    final_text: String,
    /// Refuse the handshake, so the Space falls back to a recording.
    refuse: bool,
    /// Fail after the first audio append: the adapter emits Error then
    /// Closed, exactly as it does when a live Provider drops mid-utterance.
    fail_mid: bool,
    sessions: Arc<AtomicUsize>,
    appends: Arc<AtomicUsize>,
    commits: Arc<AtomicUsize>,
    closed_sessions: Arc<AtomicUsize>,
    /// When set, the session is driven by cumulative appended audio bytes
    /// instead of a commit; each step sends its frames without a commit.
    vad: Option<VadScript>,
    /// Finalized segments the Provider emits on the first append before the
    /// client commits (a streaming turn that ends early).
    early_finals: Vec<String>,
}

/// One step of a VAD-scripted realtime session.
#[derive(Clone, Debug)]
struct VadStep {
    /// Cumulative appended audio bytes at which the frames become due.
    at_bytes: usize,
    /// Provider frames sent when this step comes due.
    frames: Vec<Value>,
}

/// The VAD script of one realtime session, with its cursor kept per
/// connection.
#[derive(Clone, Debug, Default)]
struct VadScript {
    steps: Vec<VadStep>,
    bytes: usize,
    next: usize,
}

impl VadScript {
    /// Feeds one append's decoded audio length and returns the frames due.
    fn advance(&mut self, appended: usize) -> Vec<Value> {
        self.bytes += appended;
        let mut due = Vec::new();
        while self.next < self.steps.len() && self.steps[self.next].at_bytes <= self.bytes {
            due.extend(self.steps[self.next].frames.iter().cloned());
            self.next += 1;
        }
        due
    }
}

/// What the CosyVoice endpoint does with a task.
#[derive(Clone, Default)]
struct CosyScript {
    /// Fail every task after its text arrives, so the Space falls back to
    /// the speech endpoint for the same sentence.
    fail: bool,
    tasks: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
    run_tasks: Arc<AtomicUsize>,
    continue_tasks: Arc<AtomicUsize>,
    finish_tasks: Arc<AtomicUsize>,
    closed_connections: Arc<AtomicUsize>,
    /// Refuse this many handshakes before accepting the socket.
    refuse_connections: Arc<AtomicUsize>,
}

/// One scripted assistant response of the fake realtime dialog.
#[derive(Clone, Debug)]
enum DialogResponse {
    /// A spoken message item with transcript and 24 kHz audio.
    Message {
        item_id: String,
        transcript: String,
        audio_bytes: usize,
    },
    /// One function call, with its name and raw JSON arguments.
    ToolCall {
        item_id: String,
        call_id: String,
        name: String,
        arguments: String,
    },
    /// A response that says nothing.
    Empty,
}

/// Which realtime dialog protocol the fake endpoint speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogDialect {
    OpenAi,
    Qwen,
}

/// One scripted user utterance of the fake realtime dialog.
#[derive(Clone, Debug)]
struct DialogTurn {
    /// Cumulative 24 kHz appended input bytes at which this turn is due.
    at_bytes: usize,
    /// The transcription the Provider reports for the utterance.
    transcript: String,
    /// The automatic assistant response, when the model answers the input.
    response: Option<DialogResponse>,
    /// When true, emit `input_audio_transcription.completed` AFTER the
    /// assistant response finishes (reproducing async transcription delivery).
    late_transcript: bool,
    /// When true, never emit the final transcript (the Provider dropped it).
    omit_transcript: bool,
    /// A tool call emitted right after this turn's transcript, tagged with an
    /// explicit response id and without a preceding `response.created`.
    late_tool_call: Option<DialogLateToolCall>,
}

/// One late tool call that the fake emits without creating a new response.
#[derive(Clone, Debug)]
struct DialogLateToolCall {
    response_id: String,
    item_id: String,
    call_id: String,
    name: String,
    arguments: String,
}

/// What the fake realtime dialog endpoint does.
#[derive(Clone, Default)]
struct DialogScript {
    /// Refuse the WebSocket handshake, so the Space falls back to Cascade.
    refuse: bool,
    /// Fail after the first input audio append.
    fail_mid: bool,
    /// Reject a truncate request with an error frame and close the socket.
    refuse_truncate: bool,
    /// Include `dialog_usage()` on `response.done` triggered by `response.cancel`.
    cancel_sends_usage: bool,
    /// Emit a paused `ToolCall` (and `response.created` if paused before it)
    /// right before `response.done` when `response.cancel` arrives, modeling
    /// a tool call already on the wire when the cancel raced it.
    cancel_emits_pending_tool: bool,
    /// When `cancel_emits_pending_tool` is set, also emit a message
    /// `response.output_item.added` (`OutputStarted`) for the cancelled
    /// response right before the racing `ToolCall`.
    cancel_emits_output_before_tool: bool,
    /// Hold `session.created` so the adapter waits for its handshake.
    delay_created: bool,
    /// Answer `session.update` but never send `session.updated`.
    delay_updated: bool,
    /// Hold late transcripts across appends until the next turn's speech
    /// marker arrives (rapid-turn ordering with a playback report between).
    defer_late_transcripts: bool,
    turns: Vec<DialogTurn>,
    /// Responses popped one per `response.create` the adapter sends.
    responses: VecDeque<DialogResponse>,
    /// Pauses that hold a response before its first item, final item frame, or
    /// final `response.done`.
    pauses: Arc<Mutex<VecDeque<DialogPause>>>,
    sessions: Arc<AtomicUsize>,
    opened_sessions: Arc<AtomicUsize>,
    updates: Arc<Mutex<Vec<Value>>>,
    appends: Arc<AtomicUsize>,
    truncates: Arc<Mutex<Vec<Value>>>,
    cancels: Arc<AtomicUsize>,
    tool_outputs: Arc<Mutex<Vec<Value>>>,
    contexts: Arc<Mutex<Vec<Value>>>,
    response_creates: Arc<AtomicUsize>,
    closed_sessions: Arc<AtomicUsize>,
}

/// Where a [`DialogPause`] suspends one scripted dialog response.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogPausePoint {
    BeforeCreated,
    Output,
    OutputDone,
    ResponseDone,
}

/// A pause holding one dialog response open before `response.created`, before
/// its first output item, before its final item frame, or before its
/// `response.done`.
#[derive(Clone)]
struct DialogPause {
    arrived: Arc<Notify>,
    release: Arc<Notify>,
    point: DialogPausePoint,
    /// How many earlier dialog responses still skip this pause.
    skip: usize,
}

/// A response the fake holds open until its pause is released or cancelled.
struct PendingDialogFinish {
    response_id: String,
    item_id: Option<String>,
    /// The response whose body still has to be sent (before-created or
    /// before-output pause).
    response: Option<DialogResponse>,
    /// Whether `response.created` was already emitted before pausing.
    created_sent: bool,
    /// Whether `response.output_item.done` was already emitted before pausing.
    output_done_sent: bool,
    release: Arc<Notify>,
}

/// Everything the fake upstream remembers and may hold.
#[derive(Clone, Default)]
struct Upstream {
    stt_requests: Arc<Mutex<Vec<RecordedStt>>>,
    /// Qwen realtime dialog handshake requests, with their query and headers.
    qwen_requests: Arc<Mutex<Vec<Value>>>,
    stt_text: Arc<Mutex<String>>,
    tts_requests: Arc<Mutex<Vec<RecordedTts>>>,
    /// Holds the next transcription request until released.
    stt_hold: Arc<Mutex<Option<TtsHold>>>,
    /// Holds the next realtime transcription handshake until released.
    realtime_hold: Arc<Mutex<Option<TtsHold>>>,
    /// Holds the next speech request for one sentence until released.
    tts_hold: Arc<Mutex<Option<TtsHold>>>,
    /// Sends one speech request's first chunk, then holds the rest.
    tts_hold_after_first_chunk: Arc<Mutex<Option<TtsHold>>>,
    /// Holds one speech stream open after its last chunk; its drop signal
    /// observes the server aborting the response.
    tts_hold_after_last_chunk: Arc<Mutex<Option<TtsStreamHold>>>,
    /// Sends a speech request's first chunk, then fails the stream.
    tts_fail_after_first_chunk: Arc<Mutex<bool>>,
    /// Formats the speech endpoint refuses; defaults to HTTP 400.
    tts_refuse_formats: Arc<Mutex<Vec<String>>>,
    tts_refuse_status: Arc<Mutex<u16>>,
    /// Per-input chunk byte sizes for long-audio backpressure tests.
    tts_chunk_sizes: Arc<Mutex<BTreeMap<String, usize>>>,
    chat_requests: Arc<Mutex<Vec<Value>>>,
    chat: Arc<Mutex<ChatScript>>,
    realtime: Arc<Mutex<RealtimeScript>>,
    dialog: Arc<Mutex<DialogScript>>,
    /// Wakes when the realtime session receives its first audio append.
    realtime_appended: Arc<Notify>,
    /// Wakes when a VAD-scripted session sends a completed transcript.
    realtime_vad_completed: Arc<Notify>,
    /// Wakes when a realtime session's socket closes.
    realtime_closed: Arc<Notify>,
    /// The `transcription_session.update` frames realtime sessions received.
    realtime_updates: Arc<Mutex<Vec<Value>>>,
    cosyvoice: Arc<Mutex<CosyScript>>,
    /// Wakes when a CosyVoice `task-started` is sent.
    cosyvoice_started: Arc<Notify>,
    /// Wakes when a CosyVoice session socket closes.
    cosyvoice_closed: Arc<Notify>,
    /// The CosyVoice `run-task` frames the synthesis endpoint received.
    cosyvoice_requests: Arc<Mutex<Vec<Value>>>,
}

/// A speech request to hold: which sentence, and the test's two signals.
struct TtsHold {
    input: String,
    arrived: Arc<Notify>,
    release: Arc<Notify>,
}

/// One speech stream held open after its last chunk.
struct TtsStreamHold {
    arrived: Arc<Notify>,
    release: Arc<Notify>,
    dropped: Arc<Notify>,
}

/// Wakes the test when the held speech stream is dropped.
struct StreamDropGuard(Arc<Notify>);

impl Drop for StreamDropGuard {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

struct FakeUpstream {
    base_url: String,
    state: Arc<Upstream>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeUpstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The two chunks one synthesized sentence arrives as.
const SPEECH_CHUNKS: [[u8; 2]; 2] = [[0x11, 0x00], [0x22, 0x00]];

/// The two MP3 chunks one fell-back sentence arrives as.
const MP3_CHUNKS: [[u8; 2]; 2] = [[0x49, 0x44], [0x33, 0x00]];

impl FakeUpstream {
    /// Starts one fake upstream that answers every speech and chat route.
    async fn start() -> Self {
        let state = Arc::new(Upstream::default());
        let app = Router::new()
            .route("/v1/audio/transcriptions", post(stt_handler))
            .route("/v1/audio/speech", post(tts_handler))
            .route("/v1/tts/bytes", post(tts_handler))
            .route("/v1/chat/completions", post(chat_handler))
            .route("/v1/realtime", get(realtime_handler))
            .route("/v1/listen", get(deepgram_nova_handler))
            .route("/v2/listen", get(deepgram_flux_handler))
            .route("/api-ws/v1/realtime", get(qwen_realtime_handler))
            .route("/api-ws/v1/inference", get(cosyvoice_handler))
            .with_state(Arc::clone(&state));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://{addr}/v1"),
            state,
            task,
        }
    }

    fn set_transcript(&self, text: &str) {
        *self.state.stt_text.lock().unwrap() = text.to_owned();
    }

    fn set_reply(&self, chunks: &[&str]) {
        let mut script = self.state.chat.lock().unwrap();
        script.chunks = chunks.iter().map(|chunk| (*chunk).to_owned()).collect();
        script.hold_at = None;
        script.hold = None;
    }

    /// Holds the chat reply after the chunk at `index` until released.
    fn hold_reply_after(&self, index: usize) -> (Arc<Notify>, Arc<Notify>) {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut script = self.state.chat.lock().unwrap();
        script.hold_at = Some(index);
        script.hold = Some((Arc::clone(&arrived), Arc::clone(&release)));
        (arrived, release)
    }

    /// Holds the speech request for `input` until released.
    fn hold_stt(&self) -> (Arc<Notify>, Arc<Notify>) {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.state.stt_hold.lock().unwrap() = Some(TtsHold {
            input: String::new(),
            arrived: Arc::clone(&arrived),
            release: Arc::clone(&release),
        });
        (arrived, release)
    }

    fn hold_realtime(&self) -> (Arc<Notify>, Arc<Notify>) {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.state.realtime_hold.lock().unwrap() = Some(TtsHold {
            input: String::new(),
            arrived: Arc::clone(&arrived),
            release: Arc::clone(&release),
        });
        (arrived, release)
    }

    fn hold_speech_for(&self, input: &str) -> (Arc<Notify>, Arc<Notify>) {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.state.tts_hold.lock().unwrap() = Some(TtsHold {
            input: input.to_owned(),
            arrived: Arc::clone(&arrived),
            release: Arc::clone(&release),
        });
        (arrived, release)
    }

    /// Sends the next speech request's first chunk, then holds the rest.
    fn hold_speech_after_first_chunk(&self) -> (Arc<Notify>, Arc<Notify>) {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.state.tts_hold_after_first_chunk.lock().unwrap() = Some(TtsHold {
            input: String::new(),
            arrived: Arc::clone(&arrived),
            release: Arc::clone(&release),
        });
        (arrived, release)
    }

    /// Holds the next speech stream open after its last chunk. Returns the
    /// signal that all chunks were sent, the release, and the signal that the
    /// stream was dropped after the server cancelled it.
    fn hold_speech_after_last_chunk(&self) -> (Arc<Notify>, Arc<Notify>, Arc<Notify>) {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let dropped = Arc::new(Notify::new());
        *self.state.tts_hold_after_last_chunk.lock().unwrap() = Some(TtsStreamHold {
            arrived: Arc::clone(&arrived),
            release: Arc::clone(&release),
            dropped: Arc::clone(&dropped),
        });
        (arrived, release, dropped)
    }

    fn fail_speech_after_first_chunk(&self) {
        *self.state.tts_fail_after_first_chunk.lock().unwrap() = true;
    }

    fn refuse_speech_formats(&self, formats: &[&str]) {
        *self.state.tts_refuse_formats.lock().unwrap() =
            formats.iter().map(|format| (*format).to_owned()).collect();
        *self.state.tts_refuse_status.lock().unwrap() = 400;
    }

    fn refuse_speech_formats_with_status(&self, formats: &[&str], status: u16) {
        *self.state.tts_refuse_formats.lock().unwrap() =
            formats.iter().map(|format| (*format).to_owned()).collect();
        *self.state.tts_refuse_status.lock().unwrap() = status;
    }

    fn set_speech_chunk_size_for(&self, input: &str, bytes: usize) {
        self.state
            .tts_chunk_sizes
            .lock()
            .unwrap()
            .insert(input.to_owned(), bytes);
    }

    fn fail_cosyvoice(&self) {
        self.state.cosyvoice.lock().unwrap().fail = true;
    }

    fn allow_cosyvoice(&self) {
        self.state.cosyvoice.lock().unwrap().fail = false;
    }

    fn refuse_cosyvoice_connections(&self, count: usize) {
        self.state
            .cosyvoice
            .lock()
            .unwrap()
            .refuse_connections
            .store(count, Ordering::SeqCst);
    }

    fn refuse_realtime(&self) {
        self.state.realtime.lock().unwrap().refuse = true;
    }

    fn fail_realtime_mid_utterance(&self) {
        self.state.realtime.lock().unwrap().fail_mid = true;
    }

    fn clear_realtime_mid_failure(&self) {
        self.state.realtime.lock().unwrap().fail_mid = false;
    }

    /// Drives realtime sessions by cumulative appended audio bytes, sending
    /// the given frames at each threshold without any client commit.
    fn script_vad(&self, steps: Vec<(usize, Vec<Value>)>) {
        self.state.realtime.lock().unwrap().vad = Some(VadScript {
            steps: steps
                .into_iter()
                .map(|(at_bytes, frames)| VadStep { at_bytes, frames })
                .collect(),
            ..VadScript::default()
        });
    }

    fn clear_vad(&self) {
        self.state.realtime.lock().unwrap().vad = None;
    }

    fn set_realtime_early_finals(&self, finals: &[&str]) {
        self.state.realtime.lock().unwrap().early_finals =
            finals.iter().map(|text| (*text).to_owned()).collect();
    }

    /// Scripts the native realtime dialog: the user turns triggered by input
    /// audio, and the responses popped for each `response.create`.
    /// Defers late transcripts until the next turn's speech marker, even
    /// across separate audio appends.
    fn defer_late_transcripts(&self) {
        self.state.dialog.lock().unwrap().defer_late_transcripts = true;
    }

    fn script_dialog(&self, turns: Vec<DialogTurn>, responses: Vec<DialogResponse>) {
        let mut dialog = self.state.dialog.lock().unwrap();
        dialog.turns = turns;
        dialog.responses = responses.into();
    }

    fn refuse_dialog(&self) {
        self.state.dialog.lock().unwrap().refuse = true;
    }

    fn fail_dialog_mid(&self) {
        self.state.dialog.lock().unwrap().fail_mid = true;
    }

    fn refuse_dialog_truncate(&self) {
        self.state.dialog.lock().unwrap().refuse_truncate = true;
    }

    fn dialog_cancel_sends_usage(&self) {
        self.state.dialog.lock().unwrap().cancel_sends_usage = true;
    }

    fn dialog_cancel_emits_pending_tool(&self) {
        self.state.dialog.lock().unwrap().cancel_emits_pending_tool = true;
    }

    fn dialog_cancel_emits_output_and_pending_tool(&self) {
        let mut dialog = self.state.dialog.lock().unwrap();
        dialog.cancel_emits_pending_tool = true;
        dialog.cancel_emits_output_before_tool = true;
    }

    /// Holds the next dialog response open before `response.created`.
    fn pause_dialog_before_created(&self) -> (Arc<Notify>, Arc<Notify>) {
        self.pause_dialog(DialogPausePoint::BeforeCreated)
    }

    /// Holds the next dialog response open before its final item frame.
    fn pause_dialog_before_done(&self) -> (Arc<Notify>, Arc<Notify>) {
        self.pause_dialog(DialogPausePoint::OutputDone)
    }

    /// Holds the next dialog response open right after `response.created`.
    fn pause_dialog_before_output(&self) -> (Arc<Notify>, Arc<Notify>) {
        self.pause_dialog(DialogPausePoint::Output)
    }

    /// Holds the next dialog response open after `response.output_item.done`
    /// (so `AudioEnd` reaches the client) and before `response.done`.
    fn pause_dialog_before_response_done(&self) -> (Arc<Notify>, Arc<Notify>) {
        self.pause_dialog(DialogPausePoint::ResponseDone)
    }

    fn pause_dialog(&self, point: DialogPausePoint) -> (Arc<Notify>, Arc<Notify>) {
        self.pause_dialog_after(0, point)
    }

    /// Holds a dialog response open only after skipping `skip` earlier
    /// responses, so a test can target a follow-up response.
    fn pause_dialog_after(
        &self,
        skip: usize,
        point: DialogPausePoint,
    ) -> (Arc<Notify>, Arc<Notify>) {
        let arrived = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.state
            .dialog
            .lock()
            .unwrap()
            .pauses
            .lock()
            .unwrap()
            .push_back(DialogPause {
                arrived: Arc::clone(&arrived),
                release: Arc::clone(&release),
                point,
                skip,
            });
        (arrived, release)
    }

    /// Holds the dialog handshake before `session.created`.
    fn delay_dialog_created(&self) {
        self.state.dialog.lock().unwrap().delay_created = true;
    }

    /// Never confirms `session.update` with `session.updated`.
    fn delay_dialog_updated(&self) {
        self.state.dialog.lock().unwrap().delay_updated = true;
    }

    /// The Qwen realtime dialog handshake requests this upstream received.
    fn qwen_requests(&self) -> Vec<Value> {
        self.state.qwen_requests.lock().unwrap().clone()
    }

    fn dialog_sessions(&self) -> usize {
        self.state
            .dialog
            .lock()
            .unwrap()
            .sessions
            .load(Ordering::SeqCst)
    }

    fn dialog_opened_sessions(&self) -> usize {
        self.state
            .dialog
            .lock()
            .unwrap()
            .opened_sessions
            .load(Ordering::SeqCst)
    }

    fn dialog_updates(&self) -> Vec<Value> {
        self.state
            .dialog
            .lock()
            .unwrap()
            .updates
            .lock()
            .unwrap()
            .clone()
    }

    fn dialog_appends(&self) -> usize {
        self.state
            .dialog
            .lock()
            .unwrap()
            .appends
            .load(Ordering::SeqCst)
    }

    fn dialog_truncates(&self) -> Vec<Value> {
        self.state
            .dialog
            .lock()
            .unwrap()
            .truncates
            .lock()
            .unwrap()
            .clone()
    }

    fn dialog_cancels(&self) -> usize {
        self.state
            .dialog
            .lock()
            .unwrap()
            .cancels
            .load(Ordering::SeqCst)
    }

    fn dialog_tool_outputs(&self) -> Vec<Value> {
        self.state
            .dialog
            .lock()
            .unwrap()
            .tool_outputs
            .lock()
            .unwrap()
            .clone()
    }

    fn dialog_contexts(&self) -> Vec<Value> {
        self.state
            .dialog
            .lock()
            .unwrap()
            .contexts
            .lock()
            .unwrap()
            .clone()
    }

    fn dialog_response_creates(&self) -> usize {
        self.state
            .dialog
            .lock()
            .unwrap()
            .response_creates
            .load(Ordering::SeqCst)
    }

    fn dialog_closed_sessions(&self) -> usize {
        self.state
            .dialog
            .lock()
            .unwrap()
            .closed_sessions
            .load(Ordering::SeqCst)
    }

    fn speech_inputs(&self) -> Vec<String> {
        self.state
            .tts_requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| request.input.clone())
            .collect()
    }

    fn speech_requests(&self) -> Vec<RecordedTts> {
        self.state.tts_requests.lock().unwrap().clone()
    }

    fn speech_formats(&self) -> Vec<String> {
        self.speech_requests()
            .into_iter()
            .map(|request| request.format)
            .collect()
    }

    fn realtime_updates(&self) -> Vec<Value> {
        self.state.realtime_updates.lock().unwrap().clone()
    }

    fn cosyvoice_requests(&self) -> Vec<Value> {
        self.state.cosyvoice_requests.lock().unwrap().clone()
    }

    fn stt_requests(&self) -> usize {
        self.state.stt_requests.lock().unwrap().len()
    }

    fn recordings(&self) -> Vec<RecordedStt> {
        self.state.stt_requests.lock().unwrap().clone()
    }

    fn chat_requests(&self) -> Vec<Value> {
        self.state.chat_requests.lock().unwrap().clone()
    }

    fn realtime_commits(&self) -> usize {
        self.state
            .realtime
            .lock()
            .unwrap()
            .commits
            .load(Ordering::SeqCst)
    }

    fn realtime_sessions(&self) -> usize {
        self.state
            .realtime
            .lock()
            .unwrap()
            .sessions
            .load(Ordering::SeqCst)
    }

    fn realtime_appends(&self) -> usize {
        self.state
            .realtime
            .lock()
            .unwrap()
            .appends
            .load(Ordering::SeqCst)
    }

    fn realtime_closed_sessions(&self) -> usize {
        self.state
            .realtime
            .lock()
            .unwrap()
            .closed_sessions
            .load(Ordering::SeqCst)
    }

    fn cosyvoice_tasks(&self) -> usize {
        self.state
            .cosyvoice
            .lock()
            .unwrap()
            .tasks
            .load(Ordering::SeqCst)
    }

    fn cosyvoice_connections(&self) -> usize {
        self.state
            .cosyvoice
            .lock()
            .unwrap()
            .connections
            .load(Ordering::SeqCst)
    }

    fn cosyvoice_run_tasks(&self) -> usize {
        self.state
            .cosyvoice
            .lock()
            .unwrap()
            .run_tasks
            .load(Ordering::SeqCst)
    }

    fn cosyvoice_continue_tasks(&self) -> usize {
        self.state
            .cosyvoice
            .lock()
            .unwrap()
            .continue_tasks
            .load(Ordering::SeqCst)
    }

    fn cosyvoice_finish_tasks(&self) -> usize {
        self.state
            .cosyvoice
            .lock()
            .unwrap()
            .finish_tasks
            .load(Ordering::SeqCst)
    }

    fn cosyvoice_closed_connections(&self) -> usize {
        self.state
            .cosyvoice
            .lock()
            .unwrap()
            .closed_connections
            .load(Ordering::SeqCst)
    }
}

async fn stt_handler(
    AxumState(state): AxumState<Arc<Upstream>>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    state.stt_requests.lock().unwrap().push(RecordedStt {
        content_type: headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body: body.to_vec(),
    });
    let hold = state.stt_hold.lock().unwrap().take();
    if let Some(hold) = hold {
        hold.arrived.notify_one();
        hold.release.notified().await;
    }
    let text = state.stt_text.lock().unwrap().clone();
    (
        StatusCode::OK,
        axum::Json(json!({ "text": text, "usage": {"input_tokens": 12, "output_tokens": 3} })),
    )
        .into_response()
}

async fn tts_handler(
    AxumState(state): AxumState<Arc<Upstream>>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    assert_eq!(
        headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()),
        Some("Bearer sk-voice-test")
    );
    let cartesia = body.get("output_format").is_some();
    let format = if cartesia {
        match body["output_format"]["container"].as_str() {
            Some("raw") => "pcm",
            Some("mp3") => "mp3",
            _ => "",
        }
    } else {
        body["response_format"].as_str().unwrap_or_default()
    }
    .to_owned();
    assert!(
        matches!(format.as_str(), "pcm" | "mp3"),
        "the speech endpoint received an unexpected format: {format}"
    );
    let input = if cartesia {
        body["transcript"].as_str().unwrap_or_default().to_owned()
    } else {
        body["input"].as_str().unwrap_or_default().to_owned()
    };
    let model = if cartesia {
        body["model_id"].as_str().unwrap_or_default().to_owned()
    } else {
        body["model"].as_str().unwrap_or_default().to_owned()
    };
    let voice = if cartesia {
        body["voice"]["id"].as_str().map(str::to_owned)
    } else {
        body["voice"].as_str().map(str::to_owned)
    };
    let cartesia_version = headers
        .get("cartesia-version")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    state.tts_requests.lock().unwrap().push(RecordedTts {
        input: input.clone(),
        model,
        voice,
        format: format.clone(),
        cartesia_version,
    });
    let refused = state
        .tts_refuse_formats
        .lock()
        .unwrap()
        .iter()
        .any(|refused| refused == &format);
    if refused {
        let status = *state.tts_refuse_status.lock().unwrap();
        if cartesia {
            return (
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
                axum::Json(json!({
                    "message": format!("{format} is not supported"),
                    "error_code": "invalid_format",
                })),
            )
                .into_response();
        }
        return (
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
            axum::Json(json!({"error": {"message": format!("{format} is not supported")}})),
        )
            .into_response();
    }
    let hold = {
        let mut held = state.tts_hold.lock().unwrap();
        if held.as_ref().is_some_and(|hold| hold.input == input) {
            held.take()
        } else {
            None
        }
    };
    if let Some(hold) = hold {
        hold.arrived.notify_one();
        hold.release.notified().await;
    }
    let hold_after_first = state
        .tts_hold_after_first_chunk
        .lock()
        .unwrap()
        .take()
        .map(|hold| (hold.arrived, hold.release));
    let hold_after_last = state.tts_hold_after_last_chunk.lock().unwrap().take();
    let fail_after_first = std::mem::take(&mut *state.tts_fail_after_first_chunk.lock().unwrap());
    let chunk_size = state.tts_chunk_sizes.lock().unwrap().get(&input).copied();
    let chunks: Vec<Vec<u8>> = if let Some(size) = chunk_size {
        vec![vec![0xAB; size]; 2]
    } else if format == "mp3" {
        MP3_CHUNKS.iter().map(|chunk| chunk.to_vec()).collect()
    } else {
        SPEECH_CHUNKS.iter().map(|chunk| chunk.to_vec()).collect()
    };
    let drop_guard = hold_after_last
        .as_ref()
        .map(|hold| StreamDropGuard(Arc::clone(&hold.dropped)));
    let stream = futures_util::stream::unfold(
        (
            chunks.into_iter(),
            0usize,
            hold_after_first,
            fail_after_first,
            hold_after_last,
            drop_guard,
        ),
        |(mut chunks, index, hold_after_first, fail_after_first, hold_after_last, drop_guard)| async move {
            let Some(chunk) = chunks.next() else {
                if let Some(hold) = hold_after_last {
                    hold.arrived.notify_one();
                    hold.release.notified().await;
                }
                return None;
            };
            if index == 1
                && let Some((arrived, release)) = &hold_after_first
            {
                arrived.notify_one();
                release.notified().await;
            }
            let item = if index == 1 && fail_after_first {
                Err(std::io::Error::other("scripted speech stream failure"))
            } else {
                Ok(chunk)
            };
            Some((
                item,
                (
                    chunks,
                    index + 1,
                    hold_after_first,
                    fail_after_first,
                    hold_after_last,
                    drop_guard,
                ),
            ))
        },
    );
    let content_type = if format == "mp3" {
        "audio/mpeg"
    } else {
        "application/octet-stream"
    };
    Response::builder()
        .header(CONTENT_TYPE, content_type)
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn chat_handler(
    AxumState(state): AxumState<Arc<Upstream>>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    state.chat_requests.lock().unwrap().push(body);
    let script = state.chat.lock().unwrap().clone();
    let stream = futures_util::stream::unfold((script, 0usize), |(script, index)| async move {
        if index >= script.chunks.len() {
            return None;
        }
        if Some(index) == script.hold_at
            && let Some((arrived, release)) = &script.hold
        {
            arrived.notify_one();
            release.notified().await;
        }
        let chunk = json!({"choices": [{"delta": {"content": script.chunks[index]}}]});
        let mut frame = format!("data: {chunk}\n\n");
        if index + 1 == script.chunks.len() {
            frame.push_str(
                    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n\
                     data: [DONE]\n\n",
                );
        }
        Some((Ok::<String, std::io::Error>(frame), (script, index + 1)))
    });
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn realtime_handler(
    AxumState(state): AxumState<Arc<Upstream>>,
    RawQuery(query): RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    if query
        .as_deref()
        .is_some_and(|query| query.contains("intent=transcription"))
    {
        if state.realtime.lock().unwrap().refuse {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let hold = state.realtime_hold.lock().unwrap().take();
        if let Some(hold) = hold {
            hold.arrived.notify_one();
            hold.release.notified().await;
        }
        return ws.on_upgrade(move |socket| realtime_session(socket, state));
    }
    if state.dialog.lock().unwrap().refuse {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| dialog_session(socket, state, DialogDialect::OpenAi))
}

/// The Qwen-Omni-Realtime dialog endpoint: records the handshake request and
/// serves the same scripted dialog with Qwen event names.
async fn qwen_realtime_handler(
    AxumState(state): AxumState<Arc<Upstream>>,
    RawQuery(query): RawQuery,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let authorization = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let beta = headers
        .get("openai-beta")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    state.qwen_requests.lock().unwrap().push(json!({
        "query": query,
        "authorization": authorization,
        "beta": beta,
    }));
    if query
        .as_deref()
        .is_some_and(|query| query.contains("qwen3-asr"))
    {
        if state.realtime.lock().unwrap().refuse {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        return ws.on_upgrade(move |socket| realtime_session(socket, state));
    }
    if state.dialog.lock().unwrap().refuse {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| dialog_session(socket, state, DialogDialect::Qwen))
}

/// Deepgram Nova's `/v1/listen`: manual mode emits one Results final after
/// the client's Finalize, then closes on CloseStream.
async fn deepgram_nova_handler(
    RawQuery(query): RawQuery,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        != Some("Token sk-voice-test")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if query
        .as_deref()
        .is_some_and(|query| query.contains("vad_events=true"))
    {
        return ws.on_upgrade(deepgram_nova_vad_session);
    }
    ws.on_upgrade(deepgram_nova_session)
}

/// Nova's server-VAD mode: one finalized speech turn arrives after the first
/// audio bytes, with no client commit.
async fn deepgram_nova_vad_session(mut socket: WebSocket) {
    let mut audio = false;
    while let Some(Ok(message)) = socket.recv().await {
        match message {
            WsMessage::Binary(bytes) if !bytes.is_empty() && !audio => {
                audio = true;
                for frame in [
                    json!({"type": "SpeechStarted"}),
                    json!({
                        "type": "Results",
                        "channel": {"alternatives": [{"transcript": "deepgram nova vad"}]},
                        "is_final": false,
                        "speech_final": false,
                    }),
                    json!({
                        "type": "Results",
                        "channel": {"alternatives": [{"transcript": "deepgram nova vad words"}]},
                        "is_final": true,
                        "speech_final": true,
                    }),
                ] {
                    let _ = socket.send(WsMessage::Text(frame.to_string().into())).await;
                }
            }
            WsMessage::Text(text) => {
                let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                if frame["type"] == json!("CloseStream") {
                    break;
                }
            }
            WsMessage::Close(_) => break,
            _ => {}
        }
    }
}

async fn deepgram_nova_session(mut socket: WebSocket) {
    let mut audio = false;
    while let Some(Ok(message)) = socket.recv().await {
        match message {
            WsMessage::Binary(bytes) if !bytes.is_empty() => {
                if !audio {
                    audio = true;
                    let _ = socket
                        .send(WsMessage::Text(
                            json!({
                                "type": "Results",
                                "channel": {"alternatives": [{"transcript": "deepgram nova"}]},
                                "is_final": false,
                                "speech_final": false,
                            })
                            .to_string()
                            .into(),
                        ))
                        .await;
                }
            }
            WsMessage::Text(text) => {
                let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                match frame["type"].as_str() {
                    Some("Finalize") => {
                        let transcript = if audio {
                            "deepgram nova session words"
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

/// Deepgram Flux's `/v2/listen`: Connected first, then one TurnInfo
/// EndOfTurn after the client's ForceEndTurn.
async fn deepgram_flux_handler(
    RawQuery(query): RawQuery,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        != Some("Token sk-voice-test")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if query
        .as_deref()
        .is_some_and(|query| query.contains("eot_threshold=0.7"))
    {
        return ws.on_upgrade(deepgram_flux_vad_session);
    }
    ws.on_upgrade(deepgram_flux_session)
}

/// Flux's built-in turn detection: StartOfTurn, a partial Update and only an
/// EndOfTurn final arrive from the first audio bytes.
async fn deepgram_flux_vad_session(mut socket: WebSocket) {
    let _ = socket
        .send(WsMessage::Text(
            json!({"type": "Connected"}).to_string().into(),
        ))
        .await;
    let mut audio = false;
    while let Some(Ok(message)) = socket.recv().await {
        match message {
            WsMessage::Binary(bytes) if !bytes.is_empty() && !audio => {
                audio = true;
                for frame in [
                    json!({"type": "TurnInfo", "event": "StartOfTurn", "turn_index": 0}),
                    json!({
                        "type": "TurnInfo",
                        "event": "Update",
                        "transcript": "deepgram flux vad",
                        "turn_index": 0,
                    }),
                    json!({
                        "type": "TurnInfo",
                        "event": "EndOfTurn",
                        "transcript": "deepgram flux vad words",
                        "turn_index": 0,
                        "trigger": "model",
                    }),
                ] {
                    let _ = socket.send(WsMessage::Text(frame.to_string().into())).await;
                }
            }
            WsMessage::Text(text) => {
                let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                if frame["type"] == json!("CloseStream") {
                    break;
                }
            }
            WsMessage::Close(_) => break,
            _ => {}
        }
    }
}

async fn deepgram_flux_session(mut socket: WebSocket) {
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
                    for event in [
                        json!({"type": "TurnInfo", "event": "StartOfTurn", "turn_index": 0}),
                        json!({
                            "type": "TurnInfo",
                            "event": "Update",
                            "transcript": "deepgram flux",
                            "turn_index": 0,
                        }),
                    ] {
                        let _ = socket.send(WsMessage::Text(event.to_string().into())).await;
                    }
                }
            }
            WsMessage::Text(text) => {
                let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                match frame["type"].as_str() {
                    Some("ForceEndTurn") => {
                        let transcript = if audio {
                            "deepgram flux session words"
                        } else {
                            ""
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

/// One OpenAI Realtime Transcription session: the first append earns a
/// partial, every commit a final transcript.
async fn realtime_session(mut socket: WebSocket, state: Arc<Upstream>) {
    let mut appended = false;
    let mut vad = state.realtime.lock().unwrap().vad.clone();
    while let Some(Ok(WsMessage::Text(text))) = socket.recv().await {
        let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
            continue;
        };
        let script = state.realtime.lock().unwrap().clone();
        if let Some(vad) = vad.as_mut() {
            match frame["type"].as_str().unwrap_or_default() {
                "transcription_session.update" | "session.update" => {
                    state.realtime_updates.lock().unwrap().push(frame.clone());
                    script.sessions.fetch_add(1, Ordering::SeqCst);
                    let _ = socket
                        .send(WsMessage::Text(
                            json!({ "type": "session.updated" }).to_string().into(),
                        ))
                        .await;
                }
                "input_audio_buffer.append" => {
                    script.appends.fetch_add(1, Ordering::SeqCst);
                    let bytes = frame["audio"]
                        .as_str()
                        .and_then(|audio| STANDARD.decode(audio).ok())
                        .map_or(0, |audio| audio.len());
                    for event in vad.advance(bytes) {
                        let completed = event["type"]
                            .as_str()
                            .is_some_and(|kind| kind.ends_with(".completed"));
                        let _ = socket.send(WsMessage::Text(event.to_string().into())).await;
                        if completed {
                            state.realtime_vad_completed.notify_one();
                        }
                    }
                }
                "input_audio_buffer.commit" => {
                    script.commits.fetch_add(1, Ordering::SeqCst);
                    // A VAD session should never be committed; answer anyway
                    // so a mistaken commit fails the assertion without
                    // hanging the conversation.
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
            continue;
        }
        let mut early = Vec::new();
        let reply = match frame["type"].as_str().unwrap_or_default() {
            "transcription_session.update" | "session.update" => {
                state.realtime_updates.lock().unwrap().push(frame.clone());
                script.sessions.fetch_add(1, Ordering::SeqCst);
                json!({ "type": "session.updated" })
            }
            "input_audio_buffer.append" if !appended => {
                appended = true;
                script.appends.fetch_add(1, Ordering::SeqCst);
                state.realtime_appended.notify_one();
                if script.fail_mid {
                    if !script.partial.is_empty() {
                        let partial = json!({
                            "type": "conversation.item.input_audio_transcription.delta",
                            "delta": script.partial,
                        });
                        let _ = socket
                            .send(WsMessage::Text(partial.to_string().into()))
                            .await;
                    }
                    for segment in &script.early_finals {
                        let early_final = json!({
                            "type": "conversation.item.input_audio_transcription.completed",
                            "transcript": segment,
                        });
                        let _ = socket
                            .send(WsMessage::Text(early_final.to_string().into()))
                            .await;
                    }
                    let error = json!({
                        "type": "error",
                        "error": {"message": "the Provider failed mid-utterance"},
                    });
                    let _ = socket.send(WsMessage::Text(error.to_string().into())).await;
                    break;
                }
                for segment in &script.early_finals {
                    early.push(json!({
                        "type": "conversation.item.input_audio_transcription.completed",
                        "transcript": segment,
                    }));
                }
                json!({
                    "type": "conversation.item.input_audio_transcription.delta",
                    "delta": script.partial,
                })
            }
            "input_audio_buffer.append" => {
                script.appends.fetch_add(1, Ordering::SeqCst);
                continue;
            }
            "input_audio_buffer.commit" => {
                script.commits.fetch_add(1, Ordering::SeqCst);
                json!({
                    "type": "conversation.item.input_audio_transcription.completed",
                    "transcript": script.final_text,
                })
            }
            _ => continue,
        };
        let _ = socket.send(WsMessage::Text(reply.to_string().into())).await;
        for frame in early {
            let _ = socket.send(WsMessage::Text(frame.to_string().into())).await;
        }
    }
    state
        .realtime
        .lock()
        .unwrap()
        .closed_sessions
        .fetch_add(1, Ordering::SeqCst);
    state.realtime_closed.notify_one();
}

/// Sends one provider frame on a fake realtime dialog socket.
async fn send_dialog_frame(socket: &mut WebSocket, value: Value) {
    let _ = socket.send(WsMessage::Text(value.to_string().into())).await;
}

/// The token usage the fake realtime dialog reports for one response.
fn dialog_usage() -> Value {
    json!({
        "input_tokens": 120,
        "output_tokens": 60,
        "input_token_details": {
            "text_tokens": 20,
            "audio_tokens": 100,
            "cached_tokens": 10,
        },
        "output_token_details": {
            "text_tokens": 10,
            "audio_tokens": 50,
        },
    })
}

/// The token usage the fake Qwen dialog reports for one response.
fn qwen_dialog_usage() -> Value {
    json!({
        "input_tokens": 120,
        "output_tokens": 60,
        "input_tokens_details": {
            "text_tokens": 20,
            "audio_tokens": 100,
        },
        "output_tokens_details": {
            "text_tokens": 10,
            "audio_tokens": 50,
        },
    })
}

/// The usage frame for one dialect.
fn dialog_usage_for(dialect: DialogDialect) -> Value {
    if dialect == DialogDialect::Qwen {
        qwen_dialog_usage()
    } else {
        dialog_usage()
    }
}

/// The audio-delta event name for one dialect.
fn dialog_audio_delta_type(dialect: DialogDialect) -> &'static str {
    if dialect == DialogDialect::Qwen {
        "response.audio.delta"
    } else {
        "response.output_audio.delta"
    }
}

/// The transcript-delta event name for one dialect.
fn dialog_transcript_delta_type(dialect: DialogDialect) -> &'static str {
    if dialect == DialogDialect::Qwen {
        "response.audio_transcript.delta"
    } else {
        "response.output_audio_transcript.delta"
    }
}

/// The transcript-done event name for one dialect.
fn dialog_transcript_done_type(dialect: DialogDialect) -> &'static str {
    if dialect == DialogDialect::Qwen {
        "response.audio_transcript.done"
    } else {
        "response.output_audio_transcript.done"
    }
}

/// A deterministic 24 kHz mono PCM16 audio payload of `bytes` bytes.
fn dialog_pcm(bytes: usize) -> Vec<u8> {
    (0..bytes).map(|index| (index % 251) as u8).collect()
}

/// Sends one scripted assistant response as an OpenAI Realtime event stream.
async fn send_dialog_response(
    socket: &mut WebSocket,
    response: &DialogResponse,
    response_index: &mut usize,
    pause: Option<DialogPause>,
    dialect: DialogDialect,
) -> Option<PendingDialogFinish> {
    let response_id = format!("resp_{}", *response_index);
    *response_index += 1;
    if let Some(pause) = &pause
        && pause.point == DialogPausePoint::BeforeCreated
    {
        pause.arrived.notify_one();
        return Some(PendingDialogFinish {
            response_id,
            item_id: None,
            response: Some(response.clone()),
            created_sent: false,
            output_done_sent: false,
            release: Arc::clone(&pause.release),
        });
    }
    send_dialog_frame(
        socket,
        json!({"type": "response.created", "response": {"id": response_id}}),
    )
    .await;
    if let Some(pause) = &pause
        && pause.point == DialogPausePoint::Output
    {
        pause.arrived.notify_one();
        return Some(PendingDialogFinish {
            response_id,
            item_id: None,
            response: Some(response.clone()),
            created_sent: true,
            output_done_sent: false,
            release: Arc::clone(&pause.release),
        });
    }
    send_dialog_response_body(socket, response, &response_id, pause, dialect).await
}

/// Takes the next dialog pause, skipping pauses that still target a later
/// response.
fn take_dialog_pause(state: &Upstream) -> Option<DialogPause> {
    let dialog = state.dialog.lock().unwrap();
    let mut pauses = dialog.pauses.lock().unwrap();
    let front = pauses.front_mut()?;
    if front.skip > 0 {
        front.skip -= 1;
        return None;
    }
    pauses.pop_front()
}

/// Sends the frames of one response after its `response.created`.
async fn send_dialog_response_body(
    socket: &mut WebSocket,
    response: &DialogResponse,
    response_id: &str,
    pause: Option<DialogPause>,
    dialect: DialogDialect,
) -> Option<PendingDialogFinish> {
    match response {
        DialogResponse::Message {
            item_id,
            transcript,
            audio_bytes,
        } => {
            send_dialog_frame(
                socket,
                json!({
                    "type": "response.output_item.added",
                    "response_id": response_id,
                    "item": {"id": item_id, "type": "message", "status": "in_progress"},
                }),
            )
            .await;
            let pcm = dialog_pcm(*audio_bytes);
            let split = pcm.len() / 2;
            let (first, second) = pcm.split_at(split);
            send_dialog_frame(
                socket,
                json!({
                    "type": dialog_audio_delta_type(dialect),
                    "response_id": response_id,
                    "item_id": item_id,
                    "delta": STANDARD.encode(first),
                }),
            )
            .await;
            send_dialog_frame(
                socket,
                json!({
                    "type": dialog_transcript_delta_type(dialect),
                    "item_id": item_id,
                    "delta": transcript,
                }),
            )
            .await;
            send_dialog_frame(
                socket,
                json!({
                    "type": dialog_audio_delta_type(dialect),
                    "response_id": response_id,
                    "item_id": item_id,
                    "delta": STANDARD.encode(second),
                }),
            )
            .await;
            send_dialog_frame(
                socket,
                json!({
                    "type": dialog_transcript_done_type(dialect),
                    "item_id": item_id,
                    "transcript": transcript,
                }),
            )
            .await;
            if let Some(pause) = &pause
                && pause.point == DialogPausePoint::OutputDone
            {
                pause.arrived.notify_one();
                return Some(PendingDialogFinish {
                    response_id: response_id.to_owned(),
                    item_id: Some(item_id.clone()),
                    response: None,
                    created_sent: true,
                    output_done_sent: false,
                    release: Arc::clone(&pause.release),
                });
            }
            send_dialog_frame(
                socket,
                json!({
                    "type": "response.output_item.done",
                    "response_id": response_id,
                    "item": {"id": item_id, "type": "message", "status": "completed"},
                }),
            )
            .await;
            if let Some(pause) = pause
                && pause.point == DialogPausePoint::ResponseDone
            {
                pause.arrived.notify_one();
                return Some(PendingDialogFinish {
                    response_id: response_id.to_owned(),
                    item_id: Some(item_id.clone()),
                    response: None,
                    created_sent: true,
                    output_done_sent: true,
                    release: pause.release,
                });
            }
            send_dialog_frame(
                socket,
                json!({
                    "type": "response.done",
                    "response": {
                        "id": response_id,
                        "status": "completed",
                        "usage": dialog_usage_for(dialect),
                    },
                }),
            )
            .await;
        }
        DialogResponse::ToolCall {
            item_id,
            call_id,
            name,
            arguments,
        } => {
            send_dialog_frame(
                socket,
                json!({
                    "type": "response.output_item.added",
                    "response_id": response_id,
                    "item": {
                        "id": item_id,
                        "type": "function_call",
                        "call_id": call_id,
                        "name": name,
                        "arguments": "",
                    },
                }),
            )
            .await;
            send_dialog_frame(
                socket,
                json!({
                    "type": "response.function_call_arguments.done",
                    "item_id": item_id,
                    "call_id": call_id,
                    "name": name,
                    "arguments": arguments,
                }),
            )
            .await;
            send_dialog_frame(
                socket,
                json!({
                    "type": "response.output_item.done",
                    "response_id": response_id,
                    "item": {
                        "id": item_id,
                        "type": "function_call",
                        "call_id": call_id,
                        "name": name,
                        "arguments": arguments,
                    },
                }),
            )
            .await;
            if let Some(pause) = pause
                && pause.point == DialogPausePoint::ResponseDone
            {
                pause.arrived.notify_one();
                return Some(PendingDialogFinish {
                    response_id: response_id.to_owned(),
                    item_id: Some(item_id.clone()),
                    response: None,
                    created_sent: true,
                    output_done_sent: true,
                    release: pause.release,
                });
            }
            send_dialog_frame(
                socket,
                json!({
                    "type": "response.done",
                    "response": {
                        "id": response_id,
                        "status": "completed",
                        "usage": dialog_usage_for(dialect),
                    },
                }),
            )
            .await;
        }
        DialogResponse::Empty => {
            send_dialog_frame(
                socket,
                json!({
                    "type": "response.done",
                    "response": {"id": response_id, "status": "completed"},
                }),
            )
            .await;
        }
    }
    None
}

/// One OpenAI Realtime dialog session: completes the handshake, plays the
/// scripted input turns as appended audio crosses their thresholds, and
/// answers every `response.create` with the next scripted response.
async fn dialog_session(mut socket: WebSocket, state: Arc<Upstream>, dialect: DialogDialect) {
    let (turns, mut responses, delay_created, delay_updated, defer_late) = {
        let dialog = state.dialog.lock().unwrap();
        dialog.opened_sessions.fetch_add(1, Ordering::SeqCst);
        (
            dialog.turns.clone(),
            dialog.responses.clone(),
            dialog.delay_created,
            dialog.delay_updated,
            dialog.defer_late_transcripts,
        )
    };
    if !delay_created {
        if dialect == DialogDialect::Qwen {
            send_dialog_frame(
                &mut socket,
                json!({
                    "type": "session.created",
                    "session": {"id": "sess_q", "type": "realtime"},
                }),
            )
            .await;
        } else {
            send_dialog_frame(&mut socket, json!({"type": "session.created"})).await;
        }
    }
    let mut next_turn = 0usize;
    let mut input_bytes = 0usize;
    let mut response_index = 0usize;
    let mut pending: Option<PendingDialogFinish> = None;
    // Late transcripts of earlier turns, held so the next turn's speech marker
    // can arrive first (the rapid-speech ordering the Talker must survive).
    let mut deferred_transcripts: Vec<(String, String)> = Vec::new();
    loop {
        let release = pending.as_ref().map(|finish| Arc::clone(&finish.release));
        let skip_text = tokio::select! {
            message = socket.recv() => {
                match message {
                    Some(Ok(WsMessage::Text(text))) => Some(text),
                    None => break,
                    _ => None,
                }
            }
            () = async move {
                match release {
                    Some(release) => release.notified().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                if let Some(finish) = pending.take() {
                    if let Some(response) = finish.response {
                        if !finish.created_sent {
                            send_dialog_frame(
                                &mut socket,
                                json!({
                                    "type": "response.created",
                                    "response": {"id": finish.response_id},
                                }),
                            )
                            .await;
                        }
                        send_dialog_response_body(
                            &mut socket,
                            &response,
                            &finish.response_id,
                            None,
                            dialect,
                        )
                        .await;
                    } else {
                        if !finish.output_done_sent {
                            let item_id = finish.item_id.unwrap_or_default();
                            send_dialog_frame(
                                &mut socket,
                                json!({
                                    "type": "response.output_item.done",
                                    "response_id": finish.response_id,
                                    "item": {"id": item_id, "type": "message", "status": "completed"},
                                }),
                            )
                            .await;
                        }
                        send_dialog_frame(
                            &mut socket,
                            json!({
                                "type": "response.done",
                                "response": {
                                    "id": finish.response_id,
                                    "status": "completed",
                                    "usage": dialog_usage_for(dialect),
                                },
                            }),
                        )
                        .await;
                    }
                }
                continue;
            }
        };
        let Some(skip_text) = skip_text else {
            continue;
        };
        let Ok(frame) = serde_json::from_str::<Value>(skip_text.as_str()) else {
            continue;
        };
        let script = state.dialog.lock().unwrap().clone();
        match frame["type"].as_str().unwrap_or_default() {
            "session.update" => {
                script.updates.lock().unwrap().push(frame.clone());
                script.sessions.fetch_add(1, Ordering::SeqCst);
                if !delay_updated {
                    let session = if dialect == DialogDialect::Qwen {
                        json!({
                            "id": "sess_q",
                            "audio": {
                                "input": {"format": {"type": "pcm", "sample_rate": 16000}},
                                "output": {"format": {"type": "pcm", "sample_rate": 24000}},
                            },
                        })
                    } else {
                        json!({
                            "audio": {
                                "input": {"format": {"type": "audio/pcm", "rate": 24000}},
                                "output": {"format": {"type": "audio/pcm", "rate": 24000}},
                            },
                        })
                    };
                    send_dialog_frame(
                        &mut socket,
                        json!({"type": "session.updated", "session": session}),
                    )
                    .await;
                }
            }
            "input_audio_buffer.append" => {
                script.appends.fetch_add(1, Ordering::SeqCst);
                let bytes = frame["audio"]
                    .as_str()
                    .and_then(|audio| STANDARD.decode(audio).ok())
                    .map_or(0, |audio| audio.len());
                input_bytes += bytes;
                if script.fail_mid && script.appends.load(Ordering::SeqCst) == 1 {
                    send_dialog_frame(
                        &mut socket,
                        json!({
                            "type": "error",
                            "error": {"message": "the dialog failed mid-session"},
                        }),
                    )
                    .await;
                    break;
                }
                while next_turn < turns.len() && turns[next_turn].at_bytes <= input_bytes {
                    let turn = turns[next_turn].clone();
                    next_turn += 1;
                    let item_id = format!("in_{next_turn}");
                    send_dialog_frame(
                        &mut socket,
                        json!({
                            "type": "input_audio_buffer.speech_started",
                            "item_id": item_id,
                        }),
                    )
                    .await;
                    // A new utterance's speech marker arrives before the
                    // previous turn's delayed transcript finishes.
                    for (deferred_item, deferred_text) in deferred_transcripts.drain(..) {
                        send_dialog_frame(
                            &mut socket,
                            json!({
                                "type": "conversation.item.input_audio_transcription.completed",
                                "item_id": deferred_item,
                                "transcript": deferred_text,
                            }),
                        )
                        .await;
                    }
                    if !turn.late_transcript && !turn.omit_transcript {
                        send_dialog_frame(
                            &mut socket,
                            json!({
                                "type": "conversation.item.input_audio_transcription.completed",
                                "item_id": item_id,
                                "transcript": turn.transcript,
                            }),
                        )
                        .await;
                    }
                    if let Some(late) = &turn.late_tool_call {
                        send_dialog_late_tool_call(&mut socket, late).await;
                    }
                    if let Some(response) = &turn.response {
                        let pause = take_dialog_pause(&state);
                        pending = send_dialog_response(
                            &mut socket,
                            response,
                            &mut response_index,
                            pause,
                            dialect,
                        )
                        .await;
                    }
                    if turn.late_transcript && !turn.omit_transcript {
                        deferred_transcripts.push((item_id, turn.transcript));
                    }
                }
                if !defer_late {
                    for (deferred_item, deferred_text) in deferred_transcripts.drain(..) {
                        send_dialog_frame(
                            &mut socket,
                            json!({
                                "type": "conversation.item.input_audio_transcription.completed",
                                "item_id": deferred_item,
                                "transcript": deferred_text,
                            }),
                        )
                        .await;
                    }
                }
            }
            "conversation.item.create" => {
                let item = frame["item"].clone();
                match item["type"].as_str().unwrap_or_default() {
                    "function_call_output" => {
                        script.tool_outputs.lock().unwrap().push(item.clone());
                    }
                    "message" => {
                        script.contexts.lock().unwrap().push(item.clone());
                    }
                    _ => {}
                }
            }
            "conversation.item.truncate" => {
                if script.refuse_truncate {
                    send_dialog_frame(
                        &mut socket,
                        json!({
                            "type": "error",
                            "error": {"message": "truncate refused"},
                        }),
                    )
                    .await;
                    break;
                }
                script.truncates.lock().unwrap().push(frame.clone());
            }
            "response.cancel" => {
                script.cancels.fetch_add(1, Ordering::SeqCst);
                let pending_finish = pending.take();
                let response_id = match &pending_finish {
                    Some(finish) => finish.response_id.clone(),
                    None => format!("resp_{response_index}"),
                };
                if script.cancel_emits_pending_tool
                    && let Some(finish) = pending_finish
                    && let Some(DialogResponse::ToolCall {
                        item_id,
                        call_id,
                        name,
                        arguments,
                    }) = finish.response
                {
                    if !finish.created_sent {
                        send_dialog_frame(
                            &mut socket,
                            json!({
                                "type": "response.created",
                                "response": {"id": response_id},
                            }),
                        )
                        .await;
                    }
                    if script.cancel_emits_output_before_tool {
                        send_dialog_frame(
                            &mut socket,
                            json!({
                                "type": "response.output_item.added",
                                "response_id": response_id,
                                "item": {
                                    "id": "item_late_cancelled",
                                    "type": "message",
                                    "status": "in_progress",
                                },
                            }),
                        )
                        .await;
                    }
                    send_dialog_frame(
                        &mut socket,
                        json!({
                            "type": "response.output_item.done",
                            "response_id": response_id,
                            "item": {
                                "id": item_id,
                                "type": "function_call",
                                "call_id": call_id,
                                "name": name,
                                "arguments": arguments,
                            },
                        }),
                    )
                    .await;
                }
                let response = if script.cancel_sends_usage {
                    json!({
                        "id": response_id,
                        "status": "cancelled",
                        "usage": dialog_usage_for(dialect),
                    })
                } else {
                    json!({"id": response_id, "status": "cancelled"})
                };
                send_dialog_frame(
                    &mut socket,
                    json!({
                        "type": "response.done",
                        "response": response,
                    }),
                )
                .await;
            }
            "response.create" => {
                script.response_creates.fetch_add(1, Ordering::SeqCst);
                let response = responses.pop_front().unwrap_or(DialogResponse::Empty);
                let pause = take_dialog_pause(&state);
                pending = send_dialog_response(
                    &mut socket,
                    &response,
                    &mut response_index,
                    pause,
                    dialect,
                )
                .await;
            }
            _ => {}
        }
    }
    state
        .dialog
        .lock()
        .unwrap()
        .closed_sessions
        .fetch_add(1, Ordering::SeqCst);
}

async fn cosyvoice_handler(
    AxumState(state): AxumState<Arc<Upstream>>,
    ws: WebSocketUpgrade,
) -> Response {
    let refuse = {
        let script = state.cosyvoice.lock().unwrap();
        let remaining = script.refuse_connections.load(Ordering::SeqCst);
        if remaining > 0 {
            script.refuse_connections.fetch_sub(1, Ordering::SeqCst);
            true
        } else {
            false
        }
    };
    if refuse {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| cosyvoice_session(socket, state))
}

/// One CosyVoice session: it runs one task at a time on a persistent socket.
async fn cosyvoice_session(mut socket: WebSocket, state: Arc<Upstream>) {
    state
        .cosyvoice
        .lock()
        .unwrap()
        .connections
        .fetch_add(1, Ordering::SeqCst);
    let mut active: Option<String> = None;
    let mut sentence_index = 0usize;
    let mut characters = 0_u64;
    while let Some(Ok(WsMessage::Text(text))) = socket.recv().await {
        let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
            continue;
        };
        let task_id = frame["header"]["task_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        match frame["header"]["action"].as_str().unwrap_or_default() {
            "run-task" => {
                assert_eq!(frame["payload"]["parameters"]["format"], json!("pcm"));
                assert_eq!(frame["payload"]["parameters"]["sample_rate"], json!(24_000));
                state.cosyvoice_requests.lock().unwrap().push(frame.clone());
                if frame["payload"]["model"]
                    .as_str()
                    .is_some_and(|model| model.contains("cosyvoice-v2"))
                {
                    assert_eq!(
                        frame["payload"]["parameters"]["voice"],
                        json!("longxiaochun_v2"),
                        "CosyVoice v2 uses its own default system voice"
                    );
                }
                state
                    .cosyvoice
                    .lock()
                    .unwrap()
                    .tasks
                    .fetch_add(1, Ordering::SeqCst);
                state
                    .cosyvoice
                    .lock()
                    .unwrap()
                    .run_tasks
                    .fetch_add(1, Ordering::SeqCst);
                let _ = socket
                    .send(WsMessage::Text(
                        json!({
                            "header": { "event": "task-started", "task_id": task_id }
                        })
                        .to_string()
                        .into(),
                    ))
                    .await;
                state.cosyvoice_started.notify_one();
                active = Some(task_id);
                sentence_index = 0;
                characters = 0;
            }
            "continue-task" => {
                state
                    .cosyvoice
                    .lock()
                    .unwrap()
                    .continue_tasks
                    .fetch_add(1, Ordering::SeqCst);
                let Some(active_task) = active.clone() else {
                    continue;
                };
                let input = frame["payload"]["input"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                if state.cosyvoice.lock().unwrap().fail {
                    let _ = socket
                        .send(WsMessage::Text(
                            json!({
                                "header": {
                                    "event": "task-failed",
                                    "task_id": active_task,
                                    "error_message": "scripted failure",
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await;
                    break;
                }
                let index = sentence_index;
                sentence_index += 1;
                characters += u64::try_from(input.chars().count()).unwrap_or(0);
                let generated = |kind: &str, usage: Option<u64>| {
                    let mut payload = json!({
                        "output": {
                            "type": kind,
                            "sentence": {
                                "index": index,
                                "original_text": input,
                            },
                            "original_text": input,
                        },
                    });
                    if let Some(usage) = usage {
                        payload["usage"] = json!({ "characters": usage });
                    }
                    WsMessage::Text(
                        json!({
                            "header": {
                                "event": "result-generated",
                                "task_id": active_task,
                            },
                            "payload": payload,
                        })
                        .to_string()
                        .into(),
                    )
                };
                let _ = socket.send(generated("sentence-begin", None)).await;
                let _ = socket.send(generated("sentence-synthesis", None)).await;
                for chunk in SPEECH_CHUNKS {
                    let _ = socket.send(WsMessage::Binary(chunk.to_vec().into())).await;
                }
                let _ = socket
                    .send(generated("sentence-end", Some(characters)))
                    .await;
            }
            "finish-task" => {
                state
                    .cosyvoice
                    .lock()
                    .unwrap()
                    .finish_tasks
                    .fetch_add(1, Ordering::SeqCst);
                if let Some(active_task) = active.take() {
                    let _ = socket
                        .send(WsMessage::Text(
                            json!({
                                "header": {
                                    "event": "task-finished",
                                    "task_id": active_task,
                                },
                                "payload": { "usage": { "characters": characters } },
                            })
                            .to_string()
                            .into(),
                        ))
                        .await;
                }
            }
            _ => {}
        }
    }
    state
        .cosyvoice
        .lock()
        .unwrap()
        .closed_connections
        .fetch_add(1, Ordering::SeqCst);
    state.cosyvoice_closed.notify_one();
}

// ---------------------------------------------------------------------------
// Provider, socket, and ledger helpers
// ---------------------------------------------------------------------------

fn speech_pricing() -> ModelPricing {
    ModelPricing {
        input: 0,
        output: 0,
        audio_input_per_minute: Some(6_000),
        tts_per_million_chars: Some(15_000_000),
        ..ModelPricing::free()
    }
}

/// The realtime dialog pricing the fake `gpt-realtime` Model bills at.
///
/// The rates are chosen so the usage the fake dialog reports adds up to an
/// exact integer micro-USD amount without rounding.
fn realtime_pricing() -> ModelPricing {
    ModelPricing {
        input: 0,
        output: 0,
        realtime: Some(Box::new(RealtimePricing {
            text_input_per_million: 4_000_000,
            text_output_per_million: 16_000_000,
            audio_input_per_million: 32_000_000,
            audio_output_per_million: 64_000_000,
            cached_text_input_per_million: Some(400_000),
            image_input_per_million: None,
            cached_image_input_per_million: None,
        })),
        ..ModelPricing::free()
    }
}

/// The published Qwen-Omni-Realtime rates used by the fake Model declaration.
fn qwen_realtime_pricing() -> ModelPricing {
    ModelPricing {
        input: 0,
        output: 0,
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
    }
}

/// One scripted dialog user turn.
fn dialog_turn(at_bytes: usize, transcript: &str, response: Option<DialogResponse>) -> DialogTurn {
    DialogTurn {
        at_bytes,
        transcript: transcript.to_owned(),
        response,
        late_transcript: false,
        omit_transcript: false,
        late_tool_call: None,
    }
}

/// One scripted dialog user turn whose transcription finishes after the
/// response completes.
fn dialog_turn_late_transcript(
    at_bytes: usize,
    transcript: &str,
    response: Option<DialogResponse>,
) -> DialogTurn {
    DialogTurn {
        at_bytes,
        transcript: transcript.to_owned(),
        response,
        late_transcript: true,
        omit_transcript: false,
        late_tool_call: None,
    }
}

/// One scripted dialog user turn whose final transcript never arrives.
fn dialog_turn_without_transcript(at_bytes: usize, response: Option<DialogResponse>) -> DialogTurn {
    DialogTurn {
        at_bytes,
        transcript: String::new(),
        response,
        late_transcript: false,
        omit_transcript: true,
        late_tool_call: None,
    }
}

/// One scripted dialog user turn whose Provider emits a late tool call for an
/// already ended response right after the utterance's transcript.
fn dialog_turn_with_late_tool_call(
    at_bytes: usize,
    transcript: &str,
    response_id: &str,
    item_id: &str,
    call_id: &str,
    name: &str,
    arguments: Value,
) -> DialogTurn {
    DialogTurn {
        at_bytes,
        transcript: transcript.to_owned(),
        response: None,
        late_transcript: false,
        omit_transcript: false,
        late_tool_call: Some(DialogLateToolCall {
            response_id: response_id.to_owned(),
            item_id: item_id.to_owned(),
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            arguments: arguments.to_string(),
        }),
    }
}

/// One scripted spoken dialog response with `audio_ms` of 24 kHz PCM.
fn dialog_message(item_id: &str, transcript: &str, audio_ms: usize) -> DialogResponse {
    DialogResponse::Message {
        item_id: item_id.to_owned(),
        transcript: transcript.to_owned(),
        audio_bytes: audio_ms * 48,
    }
}

/// One scripted `delegate_to_bot` tool call.
fn dialog_tool_call(item_id: &str, call_id: &str, instruction: &str) -> DialogResponse {
    dialog_tool(
        item_id,
        call_id,
        "delegate_to_bot",
        json!({ "instruction": instruction }),
    )
}

/// One scripted tool call with any Rust-owned tool name and arguments.
fn dialog_tool(item_id: &str, call_id: &str, name: &str, arguments: Value) -> DialogResponse {
    DialogResponse::ToolCall {
        item_id: item_id.to_owned(),
        call_id: call_id.to_owned(),
        name: name.to_owned(),
        arguments: arguments.to_string(),
    }
}

/// Emits one completed function-call item for an explicit response id without
/// a preceding `response.created` (a late call from an ended response).
async fn send_dialog_late_tool_call(socket: &mut WebSocket, late: &DialogLateToolCall) {
    send_dialog_frame(
        socket,
        json!({
            "type": "response.output_item.done",
            "response_id": late.response_id,
            "item": {
                "id": late.item_id,
                "type": "function_call",
                "status": "completed",
                "call_id": late.call_id,
                "name": late.name,
                "arguments": late.arguments,
            },
        }),
    )
    .await;
}

/// The realtime pricing that includes an image input rate, so the Talker
/// advertises `inspect_screen`.
fn realtime_image_pricing() -> ModelPricing {
    let mut pricing = realtime_pricing();
    if let Some(realtime) = pricing.realtime.as_deref_mut() {
        realtime.image_input_per_million = Some(5_000_000);
        realtime.cached_image_input_per_million = Some(500_000);
    }
    pricing
}

/// Enables or resets the `voice_live_talker` Labs flag.
async fn set_voice_live_talker(socket: &mut Socket, enabled: Option<bool>) {
    command(
        socket,
        Id::new(),
        CommandCall::LabsSet(neha::surface::LabsSet {
            key: "voice_live_talker".to_owned(),
            enabled,
        }),
    )
    .await;
}

/// The query of one native-capable voice conversation.
fn native_query(chat: Id) -> String {
    format!("chat={chat}&voice_protocol=2&mode=hands_free")
}

/// Opens a native conversation and checks the `ready` frame of a Talker.
async fn open_native_voice(running: &Running, token: &str, chat: Id) -> (Voice, Value) {
    let (voice, ready) = open_voice_query(running, token, &native_query(chat)).await;
    assert_eq!(ready["engine"], json!("native"), "{ready}");
    assert_eq!(ready["dialog_model"], json!("gpt-realtime"), "{ready}");
    assert_eq!(ready["stt"], json!(null), "{ready}");
    assert_eq!(ready["tts"], json!(null), "{ready}");
    assert_eq!(ready["streaming_stt"], json!(false), "{ready}");
    assert_eq!(ready["server_vad"], json!(true), "{ready}");
    (voice, ready)
}

/// Starts a hosted Space whose chat Model answers through the fake upstream,
/// with `gpt-realtime` available to the native Talker.
async fn native_fixture() -> Fixture {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    set_voice_live_talker(&mut fixture.socket, Some(true)).await;
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["gpt-realtime"],
        realtime_pricing(),
        false,
    )
    .await;
    fixture
}

/// Starts a hosted Space with a deterministic [`ManualClock`] and
/// `gpt-realtime` available to the native Talker.
async fn native_fixture_with_clock() -> (Fixture, Arc<ManualClock>) {
    let (mut fixture, clock) = fixture_with_clock(&["whisper-1"], &["tts-1"]).await;
    set_voice_live_talker(&mut fixture.socket, Some(true)).await;
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["gpt-realtime"],
        realtime_pricing(),
        false,
    )
    .await;
    (fixture, clock)
}

/// Starts a hosted Space whose only realtime dialog Model is a Qwen-Omni one.
async fn native_qwen_fixture() -> Fixture {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    set_voice_live_talker(&mut fixture.socket, Some(true)).await;
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["qwen3.5-omni-flash-realtime"],
        qwen_realtime_pricing(),
        false,
    )
    .await;
    fixture
}

/// Opens a Qwen-Omni native conversation and checks its `ready` frame.
async fn open_native_qwen_voice(running: &Running, token: &str, chat: Id) -> (Voice, Value) {
    let (voice, ready) = open_voice_query(running, token, &native_query(chat)).await;
    assert_eq!(ready["engine"], json!("native"), "{ready}");
    assert_eq!(
        ready["dialog_model"],
        json!("qwen3.5-omni-flash-realtime"),
        "{ready}"
    );
    assert_eq!(ready["stt"], json!(null), "{ready}");
    assert_eq!(ready["tts"], json!(null), "{ready}");
    assert_eq!(ready["server_vad"], json!(true), "{ready}");
    (voice, ready)
}

/// Starts a Local Bot fixture whose chat Model answers from a wire script,
/// with `gpt-realtime` available to the native Talker.
async fn native_local_wire_fixture(
    running: &Running,
    replies: Vec<neha_model_client::test_support::ScriptedReply>,
) -> (LocalBot, FakeUpstream) {
    let (mut local, upstream) = local_fixture_wire(running, replies).await;
    set_voice_live_talker(&mut local.socket, Some(true)).await;
    add_speech_models_priced(
        &mut local.socket,
        &upstream.base_url,
        &["gpt-realtime"],
        realtime_pricing(),
        false,
    )
    .await;
    (local, upstream)
}

/// Starts a Local Bot fixture with scripted chat replies and `gpt-realtime`
/// available to the native Talker.
async fn native_local_fixture(
    running: &Running,
    script: Vec<ScriptedReply>,
) -> (LocalBot, FakeUpstream) {
    let (mut local, upstream) = local_fixture(running, script).await;
    set_voice_live_talker(&mut local.socket, Some(true)).await;
    add_speech_models_priced(
        &mut local.socket,
        &upstream.base_url,
        &["gpt-realtime"],
        realtime_pricing(),
        false,
    )
    .await;
    (local, upstream)
}

/// Connects a fake Local daemon that can view and control its screen, like
/// the desktop app does; the shared fixture's Hello reports neither ability.
async fn native_local_daemon(running: &Running, token: &str, computer: Id) -> Socket {
    let mut device = raw_computer(running, token).await;
    let hello = json!({
        "type": "hello",
        "version": CHANNEL_VERSION,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": true,
        "supports_screen": true,
        "supports_local_viewing": true,
        "supports_local_control": true,
        "supports_app_control": false,
        "permissions": [],
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    device
}

/// A native-voice Local Bot whose daemon can view and control its screen.
async fn native_screen_local_fixture(
    running: &Running,
    script: Vec<ScriptedReply>,
) -> (LocalBot, FakeUpstream) {
    let (mut local, upstream) = native_local_fixture(running, script).await;
    local.device.close(None).await.ok();
    local.device = native_local_daemon(running, &local.machine, local.computer).await;
    wait_online(&mut local.socket, local.computer).await;
    (local, upstream)
}

/// Sends one ordinary User Message through the command socket and returns
/// its Message id.
async fn send_chat_message(socket: &mut Socket, chat: Id, text: &str) -> Id {
    let sent = command(
        socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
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
        }),
    )
    .await;
    serde_json::from_value(sent["message"].clone()).expect("the Message id")
}

/// Adds one Space Provider at the fake upstream declaring the speech Models
/// named, priced, and enabled.
async fn add_speech_models(socket: &mut Socket, base_url: &str, models: &[&str]) {
    add_speech_models_as(socket, base_url, models, false).await;
}

async fn add_speech_models_as(
    socket: &mut Socket,
    base_url: &str,
    models: &[&str],
    personal: bool,
) {
    add_speech_models_priced(socket, base_url, models, speech_pricing(), personal).await;
}

async fn add_speech_models_priced(
    socket: &mut Socket,
    base_url: &str,
    models: &[&str],
    pricing: ModelPricing,
    personal: bool,
) {
    let declarations: Vec<ModelDeclaration> = models
        .iter()
        .map(|model| ModelDeclaration {
            name: (*model).to_owned(),
            overrides: ModelOverrides {
                context_limit: Some(16_000),
                max_output: Some(2_000),
                reads_images: Some(false),
                tools: None,
                thinking: None,
                pricing: Some(pricing.clone()),
                speech: None,
                enabled: None,
            },
        })
        .collect();
    command(
        socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: Some("Voice".to_owned()),
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            declarations,
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: base_url.to_owned(),
            api_key: "sk-voice-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: false,
            personal,
        }),
    )
    .await;
}

async fn ledger_rows(running: &Running, account: Id) -> Vec<UsageRecordRow> {
    running
        .test_fields()
        .store
        .usage_records(Some(account), None, false)
        .await
        .unwrap()
}

/// The voice configuration the signed-in Account reads.
async fn voice_config(running: &Running, token: &str) -> Value {
    let response = http_client()
        .get(format!("{}/api/voice/config", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response.json().await.unwrap()
}

/// The `(provider, model)` identifiers of one named Model option.
fn option_ids(options: &Value, model: &str) -> (Id, Id) {
    let option = options
        .as_array()
        .unwrap()
        .iter()
        .find(|option| option["model"] == json!(model))
        .unwrap_or_else(|| panic!("the {model:?} option is in the voice config: {options}"));
    (
        serde_json::from_value(option["provider_id"].clone()).unwrap(),
        serde_json::from_value(option["model_id"].clone()).unwrap(),
    )
}

/// Whether one multipart form field reached the transcription endpoint.
fn multipart_has_field(body: &[u8], name: &str, value: &str) -> bool {
    String::from_utf8_lossy(body).contains(&format!("name=\"{name}\"\r\n\r\n{value}\r\n"))
}

async fn chat_messages(socket: &mut Socket, chat: Id) -> Vec<Value> {
    read_messages(
        socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await
    .as_array()
    .cloned()
    .unwrap()
}

/// The texts of a Chat's Messages, oldest first.
fn texts_of(messages: &[Value]) -> Vec<&str> {
    messages
        .iter()
        .map(|message| message["text"].as_str().unwrap_or_default())
        .collect()
}

/// The Messages a person wrote.
fn user_messages(messages: &[Value]) -> Vec<&Value> {
    messages
        .iter()
        .filter(|message| message["author"]["kind"] == json!("user"))
        .collect()
}

/// The Run that started the Chat's first Message.
async fn run_of_message(socket: &mut Socket, chat: Id) -> Id {
    let messages = chat_messages(socket, chat).await;
    serde_json::from_value(messages[0]["run"].clone()).expect("the Message names its Run")
}

/// One voice conversation socket, read frame by frame.
struct Voice {
    socket: Socket,
}

/// One frame the voice socket carried.
#[derive(Debug)]
enum Frame {
    Text(Value),
    Audio(u32, Vec<u8>),
    Closed(Option<(u16, String)>),
}

impl Frame {
    fn kind(&self) -> &str {
        match self {
            Self::Text(value) => value["type"].as_str().unwrap_or_default(),
            Self::Audio(_, _) => "audio",
            Self::Closed(_) => "closed",
        }
    }

    fn text(&self) -> &Value {
        match self {
            Self::Text(value) => value,
            other => panic!("expected a text frame, got {other:?}"),
        }
    }
}

type Refusal = HttpResponse<Option<Vec<u8>>>;

fn voice_request(running: &Running, token: &str, chat: Id) -> Request {
    voice_request_query(running, token, &format!("chat={chat}"))
}

/// One voice conversation request with a full query string.
fn voice_request_query(running: &Running, token: &str, query: &str) -> Request {
    let mut request = format!("ws://{}/api/voice/session?{query}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    request
}

async fn connect_voice(running: &Running, token: &str, chat: Id) -> Result<Voice, Refusal> {
    connect_voice_query(running, token, &format!("chat={chat}")).await
}

async fn connect_voice_query(
    running: &Running,
    token: &str,
    query: &str,
) -> Result<Voice, Refusal> {
    match tokio_tungstenite::connect_async(voice_request_query(running, token, query)).await {
        Ok((socket, _)) => Ok(Voice {
            socket: socket.into(),
        }),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => Err(*response),
        Err(error) => panic!("the voice handshake failed unexpectedly: {error}"),
    }
}

/// Opens a voice conversation and reads its `ready` frame.
async fn open_voice(running: &Running, token: &str, chat: Id) -> (Voice, Value) {
    open_voice_query(running, token, &format!("chat={chat}")).await
}

/// Opens a voice conversation with a full query string and reads its `ready`.
async fn open_voice_query(running: &Running, token: &str, query: &str) -> (Voice, Value) {
    let mut voice = connect_voice_query(running, token, query).await.unwrap();
    let ready = voice.next().await;
    assert_eq!(ready.kind(), "ready", "{ready:?}");
    let value = ready.text().clone();
    (voice, value)
}

/// Waits until the Chat's conversation slot is free and closes the socket
/// that proved it with a clean handshake, so the sink the slot guarded is
/// gone before the caller goes on.
async fn wait_for_slot(running: &Running, token: &str, chat: Id) {
    let deadline = wait_deadline();
    let voice = loop {
        match connect_voice(running, token, chat).await {
            Ok(voice) => break voice,
            Err(refusal) if refusal.status() == StatusCode::TOO_MANY_REQUESTS => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the conversation slot never came free"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(refusal) => panic!("unexpected refusal: {}", refusal.status()),
        }
    };
    voice.close().await;
}

impl Voice {
    async fn send(&mut self, frame: Value) {
        self.socket
            .send(Message::Text(frame.to_string().into()))
            .await
            .unwrap();
    }

    /// Reads the next frame, failing the test when none arrives in time.
    async fn next(&mut self) -> Frame {
        let deadline = wait_deadline();
        loop {
            match tokio::time::timeout_at(deadline, self.socket.next()).await {
                Err(_) => panic!("the voice socket went quiet"),
                Ok(None) => panic!("the voice socket ended without a close"),
                Ok(Some(Err(error))) => panic!("the voice socket failed: {error}"),
                Ok(Some(Ok(Message::Text(text)))) => {
                    return Frame::Text(serde_json::from_str(text.as_str()).unwrap());
                }
                Ok(Some(Ok(Message::Binary(bytes)))) => {
                    assert!(
                        bytes.len() >= 4,
                        "an audio frame starts with its sequence number"
                    );
                    let seq = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                    return Frame::Audio(seq, bytes[4..].to_vec());
                }
                Ok(Some(Ok(Message::Close(frame)))) => {
                    return Frame::Closed(
                        frame.map(|frame| (u16::from(frame.code), frame.reason.to_string())),
                    );
                }
                Ok(Some(Ok(_))) => {}
            }
        }
    }

    /// Reads until the next JSON frame of `kind`; the frames read on the way
    /// are returned in order.
    async fn until(&mut self, kind: &str) -> (Value, Vec<Frame>) {
        let mut seen = Vec::new();
        loop {
            let frame = self.next().await;
            let reached = frame.kind() == kind;
            seen.push(frame);
            if reached {
                let frame = seen.pop().expect("the reached frame");
                return (frame.text().clone(), seen);
            }
            assert!(
                !matches!(seen.last(), Some(Frame::Closed(_))),
                "the socket closed before {kind}: {seen:?}"
            );
        }
    }

    /// Reads until at least `min_bytes` of binary audio have arrived for `seq`.
    async fn until_audio_bytes(&mut self, seq: u32, min_bytes: usize) {
        let mut received = 0usize;
        while received < min_bytes {
            match self.next().await {
                Frame::Audio(frame_seq, bytes) if frame_seq == seq => {
                    received = received.saturating_add(bytes.len());
                }
                Frame::Closed(reason) => {
                    panic!(
                        "the socket closed after {received}/{min_bytes} audio bytes for seq {seq}: {reason:?}"
                    );
                }
                _ => {}
            }
        }
    }

    /// Says `milliseconds` of audio: `start`, the PCM frames, and `stop`.
    async fn say(&mut self, milliseconds: usize) {
        self.send(json!({ "type": "start", "mode": "hands_free" }))
            .await;
        self.send_pcm(pcm(milliseconds)).await;
        self.send(json!({ "type": "stop" })).await;
    }

    /// Sends `milliseconds` of audio in 20 ms frames.
    async fn send_pcm(&mut self, tone: Vec<u8>) {
        for frame in tone.chunks(640) {
            self.socket
                .send(Message::Binary(frame.to_vec().into()))
                .await
                .unwrap();
        }
    }

    /// Sends a WebSocket close frame and waits for the server's close
    /// handshake/EOF so the server has dropped both the sink registration and
    /// the Chat slot before the caller continues.
    async fn close(mut self) {
        self.socket.close(None).await.ok();
        let deadline = wait_deadline();
        loop {
            match tokio::time::timeout_at(deadline, self.socket.next()).await {
                Ok(Some(Ok(_))) => {}
                Ok(None | Some(Err(_))) => break,
                Err(_) => panic!("the voice socket never finished closing"),
            }
        }
    }
}

/// A tone of 16 kHz 16-bit mono PCM, `milliseconds` long.
fn pcm(milliseconds: usize) -> Vec<u8> {
    (0..milliseconds * 32)
        .map(|index| (index % 251) as u8)
        .collect()
}

/// Provider bytes of OpenAI realtime audio (24 kHz PCM16) for this much of
/// the 16 kHz input.
fn openai_bytes(milliseconds: usize) -> usize {
    milliseconds * 48
}

/// The frames a VAD-scripted realtime session sends when speech starts.
fn vad_started(partial: &str) -> Vec<Value> {
    vec![
        json!({ "type": "input_audio_buffer.speech_started" }),
        json!({
            "type": "conversation.item.input_audio_transcription.delta",
            "delta": partial,
        }),
    ]
}

/// The frames a VAD-scripted realtime session sends when an utterance ends.
fn vad_finished(final_text: &str) -> Vec<Value> {
    vec![
        json!({ "type": "input_audio_buffer.speech_stopped" }),
        json!({
            "type": "conversation.item.input_audio_transcription.completed",
            "transcript": final_text,
        }),
    ]
}

/// The frames a VAD-scripted realtime session sends for a failed item.
fn vad_item_failed(message: &str) -> Vec<Value> {
    vec![json!({
        "type": "conversation.item.input_audio_transcription.failed",
        "error": { "message": message },
    })]
}

/// The sequence numbers and byte counts of the audio frames read.
fn audio_log(frames: &[Frame]) -> Vec<(u32, usize)> {
    frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Audio(seq, bytes) => Some((*seq, bytes.len())),
            _ => None,
        })
        .collect()
}

/// The audio format frames the listener received, in order.
fn audio_formats(frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Text(value) if value["type"] == "audio_format" => {
                value["format"].as_str().map(str::to_owned)
            }
            _ => None,
        })
        .collect()
}

/// The sequence number and bytes of every audio frame, in order.
fn audio_bytes(frames: &[Frame]) -> Vec<(u32, Vec<u8>)> {
    frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Audio(seq, bytes) => Some((*seq, bytes.clone())),
            _ => None,
        })
        .collect()
}

/// The text of every spoken sentence frame, in order.
fn spoken_texts(frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Text(value) if value["type"] == "speaking" => {
                value["text"].as_str().map(str::to_owned)
            }
            _ => None,
        })
        .collect()
}

/// Whether the frames include a state frame of `state`.
fn has_state(frames: &[Frame], state: &str) -> bool {
    frames
        .iter()
        .any(|frame| frame.kind() == "state" && frame.text()["state"] == state)
}

/// Reads one spoken sentence and its audio end, asserting its text.
async fn wait_spoken(voice: &mut Voice, text: &str) {
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(text), "{speaking}");
    let seq = speaking["seq"].clone();
    let (end, _) = voice.until("audio_end").await;
    assert_eq!(end["seq"], seq, "{end}");
}

/// Asserts no frame of `kind` arrives within a short bounded window.
async fn assert_no_frame(voice: &mut Voice, kind: &str) {
    let outcome = tokio::time::timeout(Duration::from_millis(250), voice.until(kind)).await;
    assert!(outcome.is_err(), "unexpected {kind}: {:?}", outcome.ok());
}

/// Waits for a condition a background task settles, bounded by the test
/// deadline.
async fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = wait_deadline();
    tokio::time::timeout_at(deadline, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the condition never held");
}

/// One Space with a chat default Model, a Bot, and its 1:1 Chat.
struct Fixture {
    _directory: tempfile::TempDir,
    running: Running,
    socket: Socket,
    token: String,
    owner: Id,
    upstream: FakeUpstream,
    bot: Id,
    chat: Id,
}

async fn set_voice_realtime(socket: &mut Socket, enabled: Option<bool>) {
    command(
        socket,
        Id::new(),
        CommandCall::LabsSet(neha::surface::LabsSet {
            key: "voice_realtime".to_owned(),
            enabled,
        }),
    )
    .await;
}

/// Starts a Space in a temporary directory using a deterministic [`ManualClock`].
async fn running_with_clock() -> (tempfile::TempDir, Running, String, Arc<ManualClock>) {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = neha_space::test_support::server::start_with_clock(
        test_home(dir.path()),
        0,
        Arc::clone(&clock) as Arc<dyn neha_space::test_support::expiry::Clock>,
    )
    .await
    .unwrap();
    (dir, running, String::new(), clock)
}

/// Waits until `clock` has a pending monotonic deadline at or before
/// `now + bound`, and returns the duration to advance to fire it.
async fn wait_for_deadline_within(clock: &ManualClock, bound: Duration) -> Duration {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let before = clock.registrations();
        let now = clock.monotonic_now();
        if let Some(next) = clock.next_monotonic_deadline()
            && next <= now + bound
        {
            return next.saturating_duration_since(now);
        }
        tokio::time::timeout_at(deadline, clock.wait_for_registrations(before + 1))
            .await
            .unwrap_or_else(|_| {
                let now = clock.monotonic_now();
                let next = clock
                    .next_monotonic_deadline()
                    .map(|at| at.saturating_duration_since(now));
                panic!(
                    "the expected timer <= {bound:?} did not register on manual clock (sleepers={}, regs={}, next_monotonic={next:?})",
                    clock.sleepers(),
                    clock.registrations(),
                )
            });
    }
}

/// Starts a Space whose speech Models are the ones named, with a Bot and a
/// 1:1 Chat, every Provider at one fake upstream.
async fn fixture(stt_models: &[&str], tts_models: &[&str]) -> Fixture {
    let (directory, running, invite) = running().await;
    setup_fixture(directory, running, invite, stt_models, tts_models).await
}

/// Starts a Space like [`fixture`] backed by a deterministic [`ManualClock`].
async fn fixture_with_clock(
    stt_models: &[&str],
    tts_models: &[&str],
) -> (Fixture, Arc<ManualClock>) {
    let (directory, running, invite, clock) = running_with_clock().await;
    let fixture = setup_fixture(directory, running, invite, stt_models, tts_models).await;
    (fixture, clock)
}

async fn setup_fixture(
    directory: tempfile::TempDir,
    running: Running,
    invite: String,
    stt_models: &[&str],
    tts_models: &[&str],
) -> Fixture {
    let (mut socket, token) = admin(&running, &invite).await;
    set_voice_realtime(&mut socket, Some(true)).await;
    let owner = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account
        .id;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("hello from the recording");
    command(
        &mut socket,
        Id::new(),
        provider_add(upstream.base_url.clone()),
    )
    .await;
    if !stt_models.is_empty() {
        add_speech_models(&mut socket, &upstream.base_url, stt_models).await;
    }
    if !tts_models.is_empty() {
        add_speech_models(&mut socket, &upstream.base_url, tts_models).await;
    }
    let (bot, chat, _computer) = hosted_bot(&mut socket).await;
    Fixture {
        _directory: directory,
        running,
        socket,
        token,
        owner,
        upstream,
        bot,
        chat,
    }
}

async fn shutdown(fixture: Fixture) {
    let Fixture {
        _directory,
        running,
        mut socket,
        ..
    } = fixture;
    socket.close(None).await.ok();
    running.shutdown().await;
    drop(_directory);
}

/// One Bot on a paired Local Computer, with speech Models at a fake upstream.
async fn local_fixture(running: &Running, script: Vec<ScriptedReply>) -> (LocalBot, FakeUpstream) {
    let (mut local, _recorded, _gates) = local_bot_recording_gated(running, "", script).await;
    set_voice_realtime(&mut local.socket, Some(true)).await;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("hello from the recording");
    add_speech_models(&mut local.socket, &upstream.base_url, &["whisper-1"]).await;
    add_speech_models(&mut local.socket, &upstream.base_url, &["tts-1"]).await;
    (local, upstream)
}

/// One local Bot whose chat Model answers from a wire script, so a single
/// model reply can carry both text and a tool call.
async fn local_fixture_wire(
    running: &Running,
    replies: Vec<neha_model_client::test_support::ScriptedReply>,
) -> (LocalBot, FakeUpstream) {
    local_fixture_wire_tts(running, replies, &["tts-1"]).await
}

/// One local Bot with scripted chat replies and the named synthesis Models.
async fn local_fixture_wire_tts(
    running: &Running,
    replies: Vec<neha_model_client::test_support::ScriptedReply>,
    tts_models: &[&str],
) -> (LocalBot, FakeUpstream) {
    use neha_model_client::test_support::ScriptedModelServer;

    let server = ScriptedModelServer::builder()
        .replies(replies)
        .repeat_last(false)
        .start()
        .await;
    let base = server.base_url().to_owned();
    let provider_task = server.into_task();
    let (mut socket, token) = admin(running, "").await;
    set_voice_realtime(&mut socket, Some(true)).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let machine = machine_token_n(44);
    let (computer, machine) = paired_computer_with_token(&mut socket, running, &machine).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let device = connect_computer(running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("hello from the recording");
    add_speech_models(&mut socket, &upstream.base_url, &["whisper-1"]).await;
    add_speech_models(&mut socket, &upstream.base_url, tts_models).await;
    (
        LocalBot {
            socket,
            token,
            device,
            computer,
            machine,
            bot,
            chat,
            provider_task,
        },
        upstream,
    )
}

/// One local Bot whose parent and Subagent turns have independent scripted
/// gates, with speech Models at a fake upstream.
async fn local_subagent_fixture(
    running: &Running,
    parent_script: Vec<ScriptedReply>,
    child_script: Vec<ScriptedReply>,
) -> (
    LocalBot,
    FakeUpstream,
    Vec<Gate>,
    Vec<Gate>,
    Arc<Mutex<Vec<Value>>>,
) {
    let (base, provider_task, parent_gates, child_gates, recorded) =
        subagent_gated_provider(parent_script, child_script).await;
    let (mut socket, token) = admin(running, "").await;
    set_voice_realtime(&mut socket, Some(true)).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let machine = machine_token_n(44);
    let (computer, machine) = paired_computer_with_token(&mut socket, running, &machine).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let device = connect_computer(running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("hello from the recording");
    add_speech_models(&mut socket, &upstream.base_url, &["whisper-1"]).await;
    add_speech_models(&mut socket, &upstream.base_url, &["tts-1"]).await;
    (
        LocalBot {
            socket,
            token,
            device,
            computer,
            machine,
            bot,
            chat,
            provider_task,
        },
        upstream,
        parent_gates,
        child_gates,
        recorded,
    )
}

async fn shutdown_local(running: Running, local: LocalBot) {
    let LocalBot {
        mut device,
        mut socket,
        provider_task,
        ..
    } = local;
    device.close(None).await.ok();
    socket.close(None).await.ok();
    provider_task.abort();
    running.shutdown().await;
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_voice_conversation_needs_the_chat_owner_and_one_slot_per_chat() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let running = &fixture.running;
    let chat = fixture.chat;

    // No sign-in: the handshake itself is refused.
    let anonymous = tokio_tungstenite::connect_async(voice_request(running, "", chat)).await;
    assert!(
        matches!(&anonymous, Err(tokio_tungstenite::tungstenite::Error::Http(refusal))
            if refusal.status() == StatusCode::UNAUTHORIZED),
        "{anonymous:?}"
    );

    // A Group, an unknown identifier, and another Member's Chat are no
    // conversation of the caller's.
    let group = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::GroupCreate(GroupCreate {
            name: "Team".to_owned(),
            description: None,
            users: Vec::new(),
            bots: Vec::new(),
            public: true,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(group["group"].clone()).unwrap();
    for not_a_chat in [Id::new(), group] {
        let refused = connect_voice(running, &fixture.token, not_a_chat).await;
        assert_eq!(
            refused.as_ref().err().map(|refusal| refusal.status()),
            Some(StatusCode::NOT_FOUND),
            "a non-chat is refused"
        );
    }
    let (_member, member_token) = add_joined_member(running, "Member").await;
    let mut member_socket = open_socket(running, &member_token).await;
    set_voice_realtime(&mut member_socket, Some(true)).await;
    let (_, member_chat, _) = hosted_bot(&mut member_socket).await;
    member_socket.close(None).await.ok();
    let foreign = connect_voice(running, &fixture.token, member_chat).await;
    assert_eq!(
        foreign.as_ref().err().map(|refusal| refusal.status()),
        Some(StatusCode::NOT_FOUND),
        "another User's Chat is not readable"
    );
    // The Member may not use the owner's Bot either.
    let stranger = connect_voice(running, &member_token, chat).await;
    assert_eq!(
        stranger.as_ref().err().map(|refusal| refusal.status()),
        Some(StatusCode::NOT_FOUND),
        "a Member cannot use the owner's Bot"
    );

    // The owner opens the Chat's one conversation; a second connection is
    // refused until the first closes, then the slot is free again.
    let (voice, ready) = open_voice(running, &fixture.token, chat).await;
    assert_eq!(ready["stt"], json!("whisper-1"));
    assert_eq!(ready["tts"], json!("tts-1"));
    assert_eq!(ready["streaming_stt"], json!(false));
    assert_eq!(ready["tts_wire"], json!("http"));
    assert_eq!(ready["mode"], json!("hands_free"));
    let second = connect_voice(running, &fixture.token, chat).await;
    assert_eq!(
        second.as_ref().err().map(|refusal| refusal.status()),
        Some(StatusCode::TOO_MANY_REQUESTS),
        "one voice slot per Chat"
    );
    drop(second);
    voice.close().await;
    wait_for_slot(running, &fixture.token, chat).await;

    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_without_a_streaming_model_transcribes_the_recording_and_speaks_the_reply() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let reply = "This is the first sentence, and it is long enough. Here comes the \
                 second sentence and it is long enough!";
    fixture.upstream.set_reply(&[reply]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    let (transcript, seen) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    assert!(
        has_state(&seen, "listening"),
        "the utterance opens in the listening state: {seen:?}"
    );

    // Two sentences from one reply: the first comma is the aggressive first
    // sentence; the later short sentence end waits for its longer tail.
    let (first, _) = voice.until("speaking").await;
    assert_eq!(first["seq"], json!(1));
    assert_eq!(first["text"], json!("This is the first sentence,"));
    let (end, audio) = voice.until("audio_end").await;
    assert_eq!(end["seq"], json!(1));
    assert_eq!(audio_log(&audio), vec![(1, 2), (1, 2)]);
    let (second, _) = voice.until("speaking").await;
    assert_eq!(second["seq"], json!(2));
    assert_eq!(
        second["text"],
        json!("and it is long enough. Here comes the second sentence and it is long enough!")
    );
    let (_, audio) = voice.until("audio_end").await;
    assert_eq!(audio_log(&audio), vec![(2, 2), (2, 2)]);
    let (done, _) = voice.until("done").await;
    assert_eq!(done["type"], json!("done"));
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    // The recording reached the Provider as a WAV; the reply's sentences
    // reached the speech endpoint in order; no realtime session opened.
    let recordings = fixture.upstream.recordings();
    assert_eq!(recordings.len(), 1);
    assert!(
        recordings[0]
            .content_type
            .as_deref()
            .is_some_and(|value| value.starts_with("multipart/form-data")),
        "{recordings:?}"
    );
    assert!(
        recordings[0]
            .body
            .windows(4)
            .any(|window| window == b"RIFF")
    );
    assert!(
        recordings[0]
            .body
            .windows(9)
            .any(|window| window == b"audio/wav")
    );
    let mut spoken = fixture.upstream.speech_inputs();
    spoken.sort();
    assert_eq!(
        spoken,
        vec![
            "This is the first sentence,",
            "and it is long enough. Here comes the second sentence and it is long enough!",
        ]
    );
    assert_eq!(fixture.upstream.realtime_commits(), 0);

    // The listener's words and the Bot's reply are ordinary Messages.
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["hello from the recording", reply],
        "the conversation is one Message each way"
    );
    assert_eq!(messages[0]["author"]["kind"], json!("user"));
    assert_eq!(messages[1]["author"]["kind"], json!("bot"));

    // The Run's Model request carries the spoken-reply style; the reply
    // itself is the ordinary one.
    let requests = fixture.upstream.chat_requests();
    assert_eq!(requests.len(), 1);
    let system = requests[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("Voice conversation:"), "{system}");

    // The ledger records the transcription once and every sentence once,
    // attributed to the Bot whose reply was spoken.
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(transcribe.len(), 1, "{rows:?}");
    assert_eq!(transcribe[0].model_name, "whisper-1");
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(speech.len(), 2, "{rows:?}");
    assert!(
        speech
            .iter()
            .all(|row| row.model_name == "tts-1" && row.bot_id == Some(fixture.bot))
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_streaming_transcription_session_delivers_partials_and_a_final() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A short reply that is spoken."]);
    {
        let mut realtime = fixture.upstream.state.realtime.lock().unwrap();
        realtime.partial = "stream".to_owned();
        realtime.final_text = "streamed words".to_owned();
    }
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["streaming_stt"], json!(true));

    voice.send(json!({ "type": "start" })).await;
    // The first audio frame is answered with a partial transcript while the
    // utterance is still open.
    voice.send_pcm(pcm(20)).await;
    let (partial, _) = voice.until("partial_transcript").await;
    assert_eq!(partial["text"], json!("stream"));
    voice.send_pcm(pcm(600)).await;
    voice.send(json!({ "type": "stop" })).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("streamed words"));
    voice.until("done").await;

    // The realtime session committed once, and no recording was posted.
    assert_eq!(fixture.upstream.realtime_commits(), 1);
    assert_eq!(fixture.upstream.stt_requests(), 0);
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(transcribe.len(), 1, "{rows:?}");
    assert_eq!(
        texts_of(&chat_messages(&mut fixture.socket, fixture.chat).await),
        vec!["streamed words", "A short reply that is spoken."]
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_realtime_handshake_falls_back_to_a_recording_for_the_rest_of_the_conversation() {
    let fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A short reply that is spoken."]);
    fixture.upstream.refuse_realtime();
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["streaming_stt"], json!(true));

    for _ in 0..2 {
        voice.say(600).await;
        let (transcript, _) = voice.until("final_transcript").await;
        assert_eq!(transcript["text"], json!("hello from the recording"));
        voice.until("done").await;
    }
    // A second utterance does not retry the refused handshake.
    assert_eq!(fixture.upstream.stt_requests(), 2);
    assert_eq!(fixture.upstream.realtime_commits(), 0);

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sentences_are_synthesized_together_but_spoken_in_order() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let reply = "The first sentence is held back for the reader. The second sentence is ready \
                 at once for the reader. The third sentence is also ready for the reader.";
    let first_sentence = "The first sentence is held back for the reader.";
    fixture.upstream.set_reply(&[reply]);
    let (arrived, release) = fixture.upstream.hold_speech_for(first_sentence);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    if tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .is_err()
    {
        panic!(
            "the first sentence reaches the speech endpoint: inputs={:?} chat={}",
            fixture.upstream.speech_inputs(),
            fixture.upstream.chat_requests().len()
        );
    }
    // Every sentence is already being synthesized while the first is held.
    wait_until(|| fixture.upstream.speech_inputs().len() == 3).await;
    let (thinking, before) = voice.until("state").await;
    assert_eq!(thinking["state"], json!("thinking"), "{thinking}");
    assert!(
        before
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _))),
        "no audio precedes the first sentence: {before:?}"
    );

    release.notify_one();
    let (speaking, before) = voice.until("speaking").await;
    assert!(has_state(&before, "speaking"), "{before:?}");
    assert_eq!(speaking["seq"], json!(1));
    assert_eq!(speaking["text"], json!(first_sentence));
    let (_, audio) = voice.until("audio_end").await;
    assert_eq!(audio_log(&audio), vec![(1, 2), (1, 2)]);
    let (speaking, between) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(2), "{between:?}");
    let (_, audio) = voice.until("audio_end").await;
    assert_eq!(audio_log(&audio), vec![(2, 2), (2, 2)]);
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(3));
    let (done, audio) = voice.until("done").await;
    assert_eq!(done["type"], json!("done"));
    assert_eq!(audio_log(&audio), vec![(3, 2), (3, 2)]);
    let mut spoken = fixture.upstream.speech_inputs();
    spoken.sort();
    let mut expected = vec![
        first_sentence.to_owned(),
        "The second sentence is ready at once for the reader.".to_owned(),
        "The third sentence is also ready for the reader.".to_owned(),
    ];
    expected.sort();
    assert_eq!(spoken, expected);

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn continuous_hands_free_audio_transcribes_two_utterances_in_one_session() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    let reply = "A continuous reply is spoken.";
    fixture.upstream.set_reply(&[reply]);
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("first partial")),
        (openai_bytes(300), vad_finished("first streamed words")),
        (openai_bytes(620), vad_started("second partial")),
        (openai_bytes(900), vad_finished("second streamed words")),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    // Raw PCM without a start opens one continuous upstream-VAD session.
    voice.send_pcm(pcm(600)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("first streamed words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(reply));
    voice.until("audio_end").await;
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    // The next utterance streams into the same persistent session.
    voice.send_pcm(pcm(600)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("second streamed words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(reply));
    voice.until("audio_end").await;
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    assert_eq!(fixture.upstream.realtime_sessions(), 1);
    assert_eq!(fixture.upstream.realtime_commits(), 0);
    assert!(fixture.upstream.realtime_appends() >= 2);
    let updates = fixture.upstream.realtime_updates();
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(updates[0]["type"], json!("transcription_session.update"));
    assert_eq!(
        updates[0]["session"]["turn_detection"],
        json!({"type": "semantic_vad", "eagerness": "auto"})
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    let user = user_messages(&messages);
    assert_eq!(
        user.iter()
            .map(|message| message["text"].clone())
            .collect::<Vec<_>>(),
        vec![
            json!("first streamed words"),
            json!("second streamed words")
        ]
    );
    assert_eq!(
        messages
            .iter()
            .filter(|message| message["author"]["kind"] == json!("bot"))
            .count(),
        2,
        "{messages:?}"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(transcribe.len(), 2, "{rows:?}");
    assert!(
        transcribe
            .iter()
            .all(|row| row.model_name == "gpt-4o-transcribe")
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn overlapped_vad_utterances_dispatch_both_after_the_first_final() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A reply is spoken after the utterance."]);
    fixture.upstream.script_vad(vec![
        (
            openai_bytes(20),
            vec![json!({"type": "input_audio_buffer.speech_started"})],
        ),
        (
            openai_bytes(100),
            vec![json!({"type": "input_audio_buffer.speech_stopped"})],
        ),
        (
            openai_bytes(150),
            vec![json!({"type": "input_audio_buffer.speech_started"})],
        ),
        (
            openai_bytes(200),
            vec![json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "first words",
            })],
        ),
        (
            openai_bytes(300),
            vec![json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "second words",
            })],
        ),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    voice.send_pcm(pcm(600)).await;
    let (first, _) = voice.until("final_transcript").await;
    assert_eq!(first["text"], json!("first words"));
    let (second, _) = voice.until("final_transcript").await;
    assert_eq!(
        second["text"],
        json!("second words"),
        "the speech started while the first recorded is not lost"
    );
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;

    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    let user = user_messages(&messages);
    assert_eq!(
        user.iter()
            .map(|message| message["text"].clone())
            .collect::<Vec<_>>(),
        vec![json!("first words"), json!("second words")]
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(transcribe.len(), 2, "{rows:?}");
    assert_eq!(fixture.upstream.realtime_sessions(), 1);
    assert_eq!(fixture.upstream.realtime_commits(), 0);
    assert_eq!(fixture.upstream.stt_requests(), 0);

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn continuous_vad_overlapping_rounds_bill_each_streamed_millisecond_once() {
    let fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture.upstream.set_reply(&["A reply is spoken."]);
    // The resampler emits 2 bytes fewer than 48 bytes per input millisecond at
    // a frame boundary, so keep each threshold just inside its 100 ms frame.
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("first partial")),
        (
            openai_bytes(100) - 4,
            vec![json!({"type": "input_audio_buffer.speech_started"})],
        ),
        (openai_bytes(200) - 4, vad_finished("first words")),
        (
            openai_bytes(300) - 4,
            vec![json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "second words",
            })],
        ),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    // The second speech starts at 100 ms while the first still records, so the
    // second utterance's prebuffer repeats audio the stream already sent.
    voice.send_pcm(pcm(100)).await;
    let (partial, _) = voice.until("partial_transcript").await;
    assert_eq!(partial["text"], json!("first partial"));
    voice.send_pcm(pcm(100)).await;
    let (first, _) = voice.until("final_transcript").await;
    assert_eq!(first["text"], json!("first words"));

    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(transcribe.len(), 1, "{rows:?}");
    assert_eq!(
        transcribe[0].cost_micro_usd, 20,
        "the first utterance bills the 200 ms the stream sent: {rows:?}"
    );

    voice.send_pcm(pcm(100)).await;
    let (second, _) = voice.until("final_transcript").await;
    assert_eq!(second["text"], json!("second words"));
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(
        transcribe
            .iter()
            .map(|row| row.cost_micro_usd)
            .collect::<Vec<_>>(),
        vec![20, 10],
        "the second utterance bills only the new 100 ms, not its prebuffer: {rows:?}"
    );

    // Silence after the last Final is billed by the closing settlement.
    voice.send_pcm(pcm(100)).await;
    voice.close().await;
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(
        transcribe
            .iter()
            .map(|row| row.cost_micro_usd)
            .collect::<Vec<_>>(),
        vec![20, 10, 10],
        "the close bills the remaining 100 ms once: {rows:?}"
    );
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_failure_releases_only_its_utterance_and_the_session_continues() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A recovered reply is spoken."]);
    fixture.upstream.script_vad(vec![
        (
            openai_bytes(20),
            vec![json!({"type": "input_audio_buffer.speech_started"})],
        ),
        (
            openai_bytes(100),
            vec![json!({"type": "input_audio_buffer.speech_stopped"})],
        ),
        (
            openai_bytes(150),
            vec![json!({"type": "input_audio_buffer.speech_started"})],
        ),
        (
            openai_bytes(200),
            vad_item_failed("the item could not be transcribed"),
        ),
        (
            openai_bytes(300),
            vec![json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "recovered words",
            })],
        ),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    voice.send_pcm(pcm(600)).await;
    let (empty, before) = voice.until("transcript_empty").await;
    assert_eq!(empty["type"], json!("transcript_empty"));
    assert!(
        before.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value) if value["type"] == "error"
        )),
        "an item failure is not a session error: {before:?}"
    );
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("recovered words"));
    voice.send(json!({"type": "ping"})).await;
    let (_, after) = voice.until("pong").await;
    assert!(
        after.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value) if value["type"] == "error"
        )),
        "the session reports no error after the failed item: {after:?}"
    );

    assert_eq!(fixture.upstream.realtime_sessions(), 1);
    assert_eq!(
        fixture.upstream.realtime_closed_sessions(),
        0,
        "the persistent session stays open"
    );
    assert_eq!(fixture.upstream.realtime_commits(), 0);
    assert_eq!(
        fixture.upstream.stt_requests(),
        0,
        "an item failure is not sent to the WAV fallback"
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    let user = user_messages(&messages);
    assert_eq!(user.len(), 1, "{messages:?}");
    assert_eq!(user[0]["text"], json!("recovered words"));
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(transcribe.len(), 1, "{rows:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_vad_speech_start_barges_in_while_speaking_and_the_next_words_steer() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["This is the first sentence, and it is long enough.", " "]);
    let (_arrived, release_reply) = fixture.upstream.hold_reply_after(1);
    let (second_chunk_arrived, release_speech) = fixture.upstream.hold_speech_after_first_chunk();
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("hello")),
        (
            openai_bytes(300),
            vad_finished("hello from the streaming words"),
        ),
        (openai_bytes(620), vad_started("please also")),
        (
            openai_bytes(900),
            vad_finished("please also check the logs"),
        ),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));
    voice
        .send(json!({ "type": "client_info", "aec_active": true }))
        .await;

    voice.send_pcm(pcm(600)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the streaming words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1));
    let frame = voice.next().await;
    assert!(matches!(frame, Frame::Audio(1, _)), "{frame:?}");

    // Speech while the Bot is speaking: the server stops playback without
    // cancelling the Run, and the next transcript steers it.
    voice.send_pcm(pcm(600)).await;
    let (state, seen) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"), "{seen:?}");
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("please also check the logs"));
    let (state, seen) = voice.until("state").await;
    assert_eq!(state["state"], json!("thinking"), "{seen:?}");

    // The stopped sentence's held second chunk must not reach the listener.
    tokio::time::timeout(Duration::from_secs(5), second_chunk_arrived.notified())
        .await
        .expect("the Provider holds the sentence's second chunk");
    release_speech.notify_one();
    voice.send(json!({ "type": "ping" })).await;
    let (_, after) = voice.until("pong").await;
    assert!(
        after
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _))),
        "no audio follows the barge-in: {after:?}"
    );

    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    let run: Id = serde_json::from_value(user_messages(&messages)[0]["run"].clone()).unwrap();
    assert_eq!(
        show_run(&mut fixture.socket, run).await["status"],
        json!("running"),
        "a server-VAD barge-in stops only the speech"
    );
    use neha::record::EventKind;
    let events = live_record(&fixture.running).await;
    let steers: Vec<_> = events
        .iter()
        .filter(|event| event.kind == EventKind::RunSteered)
        .collect();
    assert_eq!(steers.len(), 1, "{steers:?}");
    assert_eq!(steers[0].data["run"], json!(run));
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::RunQueued
                && event.data["chat"] == json!(fixture.chat))
            .count(),
        1,
        "the steer queued no second Run"
    );

    fixture
        .upstream
        .set_reply(&["A fresh reply after the steer is spoken."]);
    release_reply.notify_one();
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(
        speaking["text"],
        json!("A fresh reply after the steer is spoken.")
    );
    voice.until("done").await;
    let requests = fixture.upstream.chat_requests();
    assert!(requests.len() >= 2, "{requests:?}");
    assert!(
        requests[1]
            .to_string()
            .contains("please also check the logs"),
        "the continuation request reads the steer: {}",
        requests[1]
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 2, "{messages:?}");
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        json!("succeeded")
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_during_playback_without_aec_is_ignored() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["This is the first sentence, and it is long enough.", " "]);
    let (_arrived, release_reply) = fixture.upstream.hold_reply_after(1);
    let (_speech_arrived, release_speech) = fixture.upstream.hold_speech_after_first_chunk();
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("hello")),
        (
            openai_bytes(300),
            vad_finished("hello from the streaming words"),
        ),
        (openai_bytes(620), vad_started("ignored speech")),
        (openai_bytes(900), vad_finished("ignored words")),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    voice.send_pcm(pcm(600)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the streaming words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1));
    let frame = voice.next().await;
    assert!(matches!(frame, Frame::Audio(1, _)), "{frame:?}");
    // Consume the first utterance's completed notification before the second.
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.realtime_vad_completed.notified(),
    )
    .await
    .expect("the first VAD utterance completed");

    // No client_info: AEC is off. Speech the Provider hears while the Bot
    // speaks must not barge in, preview, or become a Message.
    voice.send_pcm(pcm(600)).await;
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.realtime_vad_completed.notified(),
    )
    .await
    .expect("the ignored speech's VAD utterance completed");
    assert_no_frame(&mut voice, "final_transcript").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");

    // Playback continues: releasing the held chunk sends its audio.
    release_speech.notify_one();
    voice.send(json!({ "type": "ping" })).await;
    let (_, after) = voice.until("pong").await;
    assert!(
        after.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value) if value["type"] == "final_transcript"
        )),
        "a held speech start is not transcribed: {after:?}"
    );
    assert!(!has_state(&after, "listening"));
    release_reply.notify_one();

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speech_while_a_screen_wait_is_open_is_ignored() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture.upstream.set_reply(&["All done now."]);
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("ignored speech")),
        (openai_bytes(300), vad_finished("ignored words")),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    use neha::record::{Author, Event, EventKind};
    use neha::time::Timestamp;
    let run = Id::new();
    let approval = Id::new();
    let event = |offset: i64, kind: EventKind, data: Value| Event {
        seq: Seq::from_i64(1_000_000 + offset).unwrap(),
        kind,
        version: 1,
        at: Timestamp::now(),
        author: Author::Bot(fixture.bot),
        acting: None,
        command: None,
        data,
    };
    neha_space::test_support::server::broadcast(
        &fixture.running,
        &[
            event(
                1,
                EventKind::RunQueued,
                json!({"run": run, "chat": fixture.chat}),
            ),
            event(
                2,
                EventKind::ApprovalRequested,
                json!({
                    "run": run,
                    "chat": fixture.chat,
                    "approval": approval,
                    "summary": "the approval",
                }),
            ),
        ],
    );
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"), "{waiting}");
    wait_spoken(&mut voice, "I need your approval: the approval").await;

    // The screen owns the answer: raw speech while the Approval is open does
    // not reserve an utterance, preview, or send a Message.
    voice.send_pcm(pcm(600)).await;
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.realtime_vad_completed.notified(),
    )
    .await
    .expect("the ignored speech's VAD utterance completed");
    assert_no_frame(&mut voice, "final_transcript").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 0, "{messages:?}");
    voice.send(json!({ "type": "ping" })).await;
    let (_, after) = voice.until("pong").await;
    assert!(
        after.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value) if value["type"] == "final_transcript"
        )),
        "speech while a screen wait is open is not transcribed: {after:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_to_push_to_talk_closes_the_persistent_session_and_manual_speech_returns() {
    let fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    let reply = "A reply after switching modes is spoken.";
    fixture.upstream.set_reply(&[reply]);
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("first")),
        (openai_bytes(300), vad_finished("first continuous words")),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    voice.send_pcm(pcm(600)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("first continuous words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(reply));
    voice.until("audio_end").await;
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    // Push-to-talk closes the persistent session and keeps the manual path.
    voice
        .send(json!({ "type": "mode", "mode": "push_to_talk" }))
        .await;
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.realtime_closed.notified(),
    )
    .await
    .expect("the mode switch closes the continuous session");
    assert_eq!(fixture.upstream.realtime_closed_sessions(), 1);
    fixture.upstream.clear_vad();
    {
        let mut realtime = fixture.upstream.state.realtime.lock().unwrap();
        realtime.partial = "ptt partial".to_owned();
        realtime.final_text = "ptt words".to_owned();
    }
    voice
        .send(json!({ "type": "start", "mode": "push_to_talk" }))
        .await;
    voice.send_pcm(pcm(20)).await;
    let (partial, _) = voice.until("partial_transcript").await;
    assert_eq!(partial["text"], json!("ptt partial"));
    voice.send_pcm(pcm(580)).await;
    voice.send(json!({ "type": "stop" })).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("ptt words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(reply));
    voice.until("audio_end").await;
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.realtime_closed.notified(),
    )
    .await
    .expect("the manual session closes after its final");

    // Hands-free raw audio lazily enters continuous streaming again.
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("third")),
        (openai_bytes(300), vad_finished("third continuous words")),
    ]);
    voice
        .send(json!({ "type": "mode", "mode": "hands_free" }))
        .await;
    voice.send_pcm(pcm(600)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("third continuous words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(reply));
    voice.until("audio_end").await;
    voice.until("done").await;

    assert_eq!(fixture.upstream.realtime_sessions(), 3);
    assert_eq!(fixture.upstream.realtime_commits(), 1);
    let updates = fixture.upstream.realtime_updates();
    assert_eq!(updates.len(), 3, "{updates:?}");
    assert_eq!(
        updates[0]["session"]["turn_detection"],
        json!({"type": "semantic_vad", "eagerness": "auto"})
    );
    assert_eq!(
        updates[1]["session"]["turn_detection"],
        json!(null),
        "push-to-talk manual sessions keep the commit protocol"
    );
    assert_eq!(
        updates[2]["session"]["turn_detection"],
        json!({"type": "semantic_vad", "eagerness": "auto"})
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_continuous_session_failure_announces_local_vad_and_falls_back_to_the_recording() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    let reply = "A fallback reply is spoken.";
    fixture.upstream.set_reply(&[reply]);
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("half")),
        (
            openai_bytes(260),
            vec![json!({
                "type": "error",
                "error": {"message": "the Provider failed mid-utterance"},
            })],
        ),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    voice.send_pcm(pcm(350)).await;
    let (turn, seen) = voice.until("turn_detection").await;
    assert_eq!(turn["server_vad"], json!(false), "{turn}");
    assert!(
        !seen
            .iter()
            .any(|frame| matches!(frame, Frame::Text(value) if value["type"] == "error")),
        "the fallback comes before any error: {seen:?}"
    );
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(reply));
    voice.until("audio_end").await;
    voice.until("done").await;

    assert_eq!(fixture.upstream.realtime_sessions(), 1);
    assert_eq!(fixture.upstream.realtime_commits(), 0);
    assert_eq!(fixture.upstream.stt_requests(), 1);
    let updates = fixture.upstream.realtime_updates();
    assert_eq!(updates.len(), 1);
    assert_eq!(
        updates[0]["session"]["turn_detection"],
        json!({"type": "semantic_vad", "eagerness": "auto"})
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(
        transcribe.len(),
        2,
        "the failed live stream and its recording fallback are both billed: {rows:?}"
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");
    assert_eq!(texts_of(&messages)[0], "hello from the recording");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_continuous_handshake_failure_announces_local_vad_and_serves_manual_fallback() {
    let fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    let reply = "A manual fallback reply is spoken.";
    fixture.upstream.set_reply(&[reply]);
    fixture.upstream.refuse_realtime();
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    voice.send_pcm(pcm(200)).await;
    let (turn, seen) = voice.until("turn_detection").await;
    assert_eq!(turn["server_vad"], json!(false), "{turn}");
    assert!(
        !seen
            .iter()
            .any(|frame| matches!(frame, Frame::Text(value) if value["type"] == "error")),
        "the HTTP fallback serves without an error: {seen:?}"
    );
    assert_eq!(fixture.upstream.realtime_sessions(), 0);

    // The client returns to local VAD and sends the manual start/stop.
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(reply));
    voice.until("audio_end").await;
    voice.until("done").await;
    assert_eq!(fixture.upstream.stt_requests(), 1);
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(transcribe.len(), 1, "{rows:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_speech_without_a_final_releases_its_utterance_for_barge_in() {
    let (fixture, clock) = fixture_with_clock(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture.upstream.set_reply(&[
        "This is the first sentence, and it is long enough. A second sentence follows.",
        " ",
    ]);
    let (_arrived, release_reply) = fixture.upstream.hold_reply_after(1);
    let (_speech_arrived, release_speech) = fixture.upstream.hold_speech_after_first_chunk();
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("hello")),
        (
            openai_bytes(300),
            vad_finished("hello from the streaming words"),
        ),
        (
            openai_bytes(620),
            vec![json!({"type": "input_audio_buffer.speech_started"})],
        ),
        (
            openai_bytes(700),
            vec![json!({"type": "input_audio_buffer.speech_stopped"})],
        ),
        (
            openai_bytes(820),
            vec![json!({"type": "input_audio_buffer.speech_started"})],
        ),
        (
            openai_bytes(920),
            vec![json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "please also check the logs",
            })],
        ),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));
    voice
        .send(json!({ "type": "client_info", "aec_active": true }))
        .await;

    voice.send_pcm(pcm(600)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the streaming words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1));
    let frame = voice.next().await;
    assert!(matches!(frame, Frame::Audio(1, _)), "{frame:?}");

    // A voice-activity start that stops without a Final must not hold the
    // utterance open forever. Send 40 ms then 80 ms so 16->24 kHz linear
    // resampling cleanly crosses the 620 ms speech_started and 700 ms
    // speech_stopped thresholds (while staying under 820 ms).
    voice.send_pcm(pcm(40)).await;
    let (state, seen) = voice.until("state").await;
    assert_eq!(
        state["state"],
        json!("listening"),
        "the speech barges in: {seen:?}"
    );
    voice.send_pcm(pcm(80)).await;
    let wait = wait_for_deadline_within(&clock, Duration::from_secs(2)).await;
    let before_rearm = clock.registrations();
    clock.advance(wait);
    tokio::time::timeout(
        Duration::from_secs(5),
        clock.wait_for_registrations(before_rearm + 1),
    )
    .await
    .expect("stt_timer re-armed after expiring speech-stop tail");

    // After the phantom utterance's tail window expires, the next speech opens
    // a fresh utterance cleanly instead of being queued behind the phantom one.
    voice.send_pcm(pcm(240)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("please also check the logs"));

    release_speech.notify_one();
    voice.send(json!({ "type": "ping" })).await;
    let (_, after) = voice.until("pong").await;
    assert!(
        after
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _))),
        "no audio follows the barge-in: {after:?}"
    );
    release_reply.notify_one();
    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_continuation_final_after_the_tail_window_dispatches_without_a_new_speech_start() {
    let (mut fixture, clock) = fixture_with_clock(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A reply after the continuation."]);
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("first partial")),
        (
            openai_bytes(100),
            vec![json!({"type": "input_audio_buffer.speech_stopped"})],
        ),
        (
            openai_bytes(300),
            vec![json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "continued words",
            })],
        ),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    voice.send_pcm(pcm(120)).await;
    let (partial, _) = voice.until("partial_transcript").await;
    assert_eq!(partial["text"], json!("first partial"));
    // Let the speech-stop tail window expire before the Provider finalizes.
    let wait = wait_for_deadline_within(&clock, Duration::from_secs(2)).await;
    let before_rearm = clock.registrations();
    clock.advance(wait);
    tokio::time::timeout(
        Duration::from_secs(5),
        clock.wait_for_registrations(before_rearm + 1),
    )
    .await
    .expect("stt_timer re-armed after expiring speech-stop tail");

    // The voice resumes and the Provider finalizes the turn without sending
    // another speech_started.
    voice.send_pcm(pcm(240)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("continued words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!("A reply after the continuation."));
    voice.until("done").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(
        user_messages(&messages)[0]["text"],
        json!("continued words"),
        "the continuation becomes an ordinary Message: {messages:?}"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(transcribe.len(), 1, "{rows:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_continuation_final_while_speaking_with_aec_preserves_speech() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["This is the first sentence, and it is long enough.", " "]);
    let (_arrived, release_reply) = fixture.upstream.hold_reply_after(1);
    let (_speech_arrived, release_speech) = fixture.upstream.hold_speech_after_first_chunk();
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("hello")),
        (
            openai_bytes(300),
            vad_finished("hello from the streaming words"),
        ),
        (
            openai_bytes(640),
            vec![json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "   ",
            })],
        ),
        (
            openai_bytes(740),
            vec![json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "late ignored continuation",
            })],
        ),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));
    voice
        .send(json!({ "type": "client_info", "aec_active": true }))
        .await;

    voice.send_pcm(pcm(600)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the streaming words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1));
    let frame = voice.next().await;
    assert!(matches!(frame, Frame::Audio(1, _)), "{frame:?}");
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.realtime_vad_completed.notified(),
    )
    .await
    .expect("the first VAD utterance completed");

    // A whitespace continuation Final while speaking with AEC active must not
    // overwrite the speaking state to listening, emit transcript_empty, or
    // interrupt active TTS playback; it must also close continuation_open so a
    // subsequent unprompted Final cannot barge in either.
    voice.send_pcm(pcm(100)).await;
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.realtime_vad_completed.notified(),
    )
    .await
    .expect("the empty continuation Final arrived");
    voice.send_pcm(pcm(100)).await;
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.realtime_vad_completed.notified(),
    )
    .await
    .expect("the post-reset continuation Final arrived");

    release_speech.notify_one();
    release_reply.notify_one();
    let (_, before_done) = voice.until("done").await;
    assert!(
        before_done
            .iter()
            .any(|frame| matches!(frame, Frame::Audio(1, _))),
        "remaining TTS audio completes uninterrupted: {before_done:?}"
    );
    assert!(
        !has_state(&before_done, "listening"),
        "empty continuation must not switch active speaking state to listening: {before_done:?}"
    );
    assert!(
        before_done.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value)
                if value["type"] == "transcript_empty" || value["type"] == "final_transcript"
        )),
        "empty continuation must not emit transcript_empty or barge in: {before_done:?}"
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn continuation_item_failed_while_speaking_with_aec_preserves_speech() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["This is the first sentence, and it is long enough.", " "]);
    let (_arrived, release_reply) = fixture.upstream.hold_reply_after(1);
    let (_speech_arrived, release_speech) = fixture.upstream.hold_speech_after_first_chunk();
    fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("hello")),
        (
            openai_bytes(300),
            vad_finished("hello from the streaming words"),
        ),
        (openai_bytes(640), vad_item_failed("background noise")),
        (
            openai_bytes(740),
            vec![json!({
                "type": "conversation.item.input_audio_transcription.completed",
                "transcript": "late ignored continuation",
            })],
        ),
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));
    voice
        .send(json!({ "type": "client_info", "aec_active": true }))
        .await;

    voice.send_pcm(pcm(600)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the streaming words"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1));
    let frame = voice.next().await;
    assert!(matches!(frame, Frame::Audio(1, _)), "{frame:?}");
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.realtime_vad_completed.notified(),
    )
    .await
    .expect("the first VAD utterance completed");

    // An ItemFailed while continuation_open is set during active speech must
    // close continuation_open without emitting transcript_empty or switching
    // state to listening.
    voice.send_pcm(pcm(200)).await;
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.realtime_vad_completed.notified(),
    )
    .await
    .expect("the post-reset continuation Final arrived after ItemFailed");

    release_speech.notify_one();
    release_reply.notify_one();
    let (_, before_done) = voice.until("done").await;
    assert!(
        before_done
            .iter()
            .any(|frame| matches!(frame, Frame::Audio(1, _))),
        "remaining TTS audio completes uninterrupted: {before_done:?}"
    );
    assert!(
        !has_state(&before_done, "listening"),
        "failed continuation must not switch active speaking state to listening: {before_done:?}"
    );
    assert!(
        before_done.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value)
                if value["type"] == "transcript_empty" || value["type"] == "final_transcript"
        )),
        "failed continuation must not emit transcript_empty or barge in: {before_done:?}"
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_a_continuous_session_bills_its_streamed_audio() {
    let fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    // Only silence streams: no speech start and no Final ever arrives.
    voice.send_pcm(pcm(600)).await;
    wait_until(|| fixture.upstream.realtime_appends() >= 1).await;
    assert!(
        ledger_rows(&fixture.running, fixture.owner)
            .await
            .is_empty(),
        "nothing is billed while the stream is still open"
    );
    voice.close().await;

    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(
        transcribe.len(),
        1,
        "closing the stream bills its actually sent audio: {rows:?}"
    );
    assert_eq!(transcribe[0].model_name, "gpt-4o-transcribe");
    assert_eq!(
        transcribe[0].cost_micro_usd, 60,
        "600 ms of streamed silence bills once: {rows:?}"
    );
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_to_talk_accumulates_early_finals_and_commits_the_tail() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A push to talk reply is spoken."]);
    {
        let mut realtime = fixture.upstream.state.realtime.lock().unwrap();
        realtime.partial = "early partial".to_owned();
        realtime.final_text = "tail words".to_owned();
    }
    fixture
        .upstream
        .set_realtime_early_finals(&["first segment"]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice
        .send(json!({"type": "start", "mode": "push_to_talk"}))
        .await;
    voice.send_pcm(pcm(200)).await;
    let (partial, _) = voice.until("partial_transcript").await;
    assert_eq!(partial["text"], json!("early partial"));
    let (preview, _) = voice.until("partial_transcript").await;
    assert_eq!(
        preview["text"],
        json!("first segment"),
        "the early Final is previewed before the release"
    );
    voice.send(json!({"type": "stop"})).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(
        transcript["text"],
        json!("first segment tail words"),
        "the release commits the tail and merges the earlier segment"
    );
    voice.until("speaking").await;
    voice.until("done").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(
        user_messages(&messages)[0]["text"],
        json!("first segment tail words")
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(transcribe.len(), 1, "{rows:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_to_talk_keeps_a_sentence_that_repeats_the_bots_speech() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let reply = "The weather is sunny today.";
    fixture.upstream.set_reply(&[reply]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    let (speaking, _) = voice.until("speaking").await;
    let spoken = speaking["text"].as_str().unwrap().to_owned();
    assert_eq!(spoken, reply);
    voice.until("done").await;

    // Repeating the Bot's sentence while holding push-to-talk is deliberate
    // speech, not playback echo.
    fixture.upstream.set_transcript(&spoken);
    voice
        .send(json!({"type": "start", "mode": "push_to_talk"}))
        .await;
    voice.send_pcm(pcm(600)).await;
    voice.send(json!({"type": "stop"})).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(
        transcript["text"],
        json!(spoken),
        "push-to-talk skips playback-echo filtering"
    );
    voice.until("done").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 2, "{messages:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn session_vad_query_overrides_openai_detection_and_off_keeps_manual_commits() {
    // An explicit server_vad keeps continuous streaming but uses OpenAI's
    // fixed-threshold server VAD settings.
    let server_fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    server_fixture
        .upstream
        .set_reply(&["A server vad reply is spoken."]);
    server_fixture.upstream.script_vad(vec![
        (openai_bytes(20), vad_started("server partial")),
        (openai_bytes(300), vad_finished("server vad words")),
    ]);
    let query = format!("chat={}&vad=server_vad", server_fixture.chat);
    let (mut voice, ready) =
        open_voice_query(&server_fixture.running, &server_fixture.token, &query).await;
    assert_eq!(ready["server_vad"], json!(true));
    voice.send_pcm(pcm(600)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("server vad words"));
    voice.until("speaking").await;
    voice.until("done").await;
    let updates = server_fixture.upstream.realtime_updates();
    assert_eq!(
        updates[0]["session"]["turn_detection"],
        json!({
            "type": "server_vad",
            "threshold": 0.5,
            "prefix_padding_ms": 300,
            "silence_duration_ms": 500,
        })
    );
    assert_eq!(server_fixture.upstream.realtime_commits(), 0);
    voice.close().await;
    shutdown(server_fixture).await;

    // off turns upstream VAD off and keeps the manual start/stop/commit path.
    let fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture.upstream.set_reply(&["A manual reply is spoken."]);
    {
        let mut realtime = fixture.upstream.state.realtime.lock().unwrap();
        realtime.partial = "manual partial".to_owned();
        realtime.final_text = "manual words".to_owned();
    }
    let query = format!("chat={}&vad=off", fixture.chat);
    let (mut voice, ready) = open_voice_query(&fixture.running, &fixture.token, &query).await;
    assert_eq!(ready["server_vad"], json!(false));
    voice.send(json!({ "type": "start" })).await;
    voice.send_pcm(pcm(20)).await;
    let (partial, _) = voice.until("partial_transcript").await;
    assert_eq!(partial["text"], json!("manual partial"));
    voice.send_pcm(pcm(580)).await;
    voice.send(json!({ "type": "stop" })).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("manual words"));
    voice.until("speaking").await;
    voice.until("done").await;
    let updates = fixture.upstream.realtime_updates();
    assert_eq!(updates[0]["session"]["turn_detection"], json!(null));
    assert_eq!(fixture.upstream.realtime_commits(), 1);
    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_qwen_session_reports_semantic_vad_as_ready() {
    let fixture = fixture(&["qwen3-asr-flash-realtime"], &["tts-1"]).await;
    let query = format!("chat={}&vad=semantic_vad", fixture.chat);
    let (voice, ready) = open_voice_query(&fixture.running, &fixture.token, &query).await;
    assert_eq!(ready["stt"], json!("qwen3-asr-flash-realtime"));
    assert_eq!(
        ready["server_vad"],
        json!(true),
        "Qwen's semantic request resolves to its server VAD"
    );
    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_barge_in_stops_the_speech_without_cancelling_the_run_and_a_new_utterance_steers_it() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["This is the first sentence, and it is long enough.", " "]);
    let (_arrived, release_reply) = fixture.upstream.hold_reply_after(1);
    let (second_chunk_arrived, release_speech) = fixture.upstream.hold_speech_after_first_chunk();
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    // The first clause starts playing while the Model still streams.
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1));
    let frame = voice.next().await;
    assert!(matches!(frame, Frame::Audio(1, _)), "{frame:?}");

    voice.send(json!({ "type": "barge_in" })).await;
    let (state, seen) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"), "{seen:?}");
    // The rest of the held sentence must not reach the listener once the
    // Provider sends it; a ping answered after it proves the queue is empty.
    tokio::time::timeout(Duration::from_secs(5), second_chunk_arrived.notified())
        .await
        .expect("the Provider holds the sentence's second chunk");
    release_speech.notify_one();
    voice.send(json!({ "type": "ping" })).await;
    let (_, after) = voice.until("pong").await;
    assert!(
        after
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _))),
        "no audio follows a barge-in: {after:?}"
    );

    // The Run is still active and the Chat still has its one Message.
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");
    assert_eq!(texts_of(&messages)[0], "hello from the recording");
    let run: Id = serde_json::from_value(messages[0]["run"].clone()).unwrap();
    assert_eq!(
        show_run(&mut fixture.socket, run).await["status"],
        json!("running"),
        "a barge-in stops only the speech"
    );

    // The next words steer the same Run rather than starting a new one.
    fixture
        .upstream
        .set_transcript("please also check the logs");
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("please also check the logs"));
    let (state, seen) = voice.until("state").await;
    assert_eq!(state["state"], json!("thinking"), "{seen:?}");
    use neha::record::EventKind;
    let events = live_record(&fixture.running).await;
    let steers: Vec<_> = events
        .iter()
        .filter(|event| event.kind == EventKind::RunSteered)
        .collect();
    assert_eq!(steers.len(), 1, "{steers:?}");
    assert_eq!(steers[0].data["run"], json!(run));
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::RunQueued
                && event.data["chat"] == json!(fixture.chat))
            .count(),
        1,
        "the steer queued no second Run"
    );

    // The continuation reads the steer and its reply is spoken.
    fixture
        .upstream
        .set_reply(&["A fresh reply after the steer is spoken."]);
    release_reply.notify_one();
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(
        speaking["text"],
        json!("A fresh reply after the steer is spoken.")
    );
    voice.until("done").await;
    let requests = fixture.upstream.chat_requests();
    assert!(requests.len() >= 2, "{requests:?}");
    assert!(
        requests[1]
            .to_string()
            .contains("please also check the logs"),
        "the continuation request reads the steer: {}",
        requests[1]
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 2, "{messages:?}");
    assert_eq!(
        wait_run(&mut fixture.socket, run).await["status"],
        json!("succeeded")
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_is_briefed_but_never_answered_by_voice() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = local_fixture(
        &running,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("All done now."),
        ],
    )
    .await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    // The words become a Message; the Bot's tool asks for an Approval, which
    // reaches the listener as a brief and a wait.
    voice.say(600).await;
    voice.until("final_transcript").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"), "{waiting}");
    let summary = waiting["summary"].as_str().unwrap().to_owned();
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    // The screen owns the decision; the listener hears the card's summary
    // before silence. The wait stays on screen.
    let brief = format!("I need your approval: {summary}");
    wait_spoken(&mut voice, &brief).await;
    assert!(
        upstream.speech_inputs().iter().any(|input| input == &brief),
        "the approval brief is spoken: {:?}",
        upstream.speech_inputs()
    );
    let run = run_of_message(&mut local.socket, local.chat).await;
    let shown = show_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("waiting"), "{shown}");

    // Speaking "allow" decides nothing and sends nothing: the Approval still
    // waits, and the Chat holds one Message from the person.
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    let (state, seen) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"), "{seen:?}");
    assert_eq!(approvals_in(&mut local.socket, None).await.len(), 1);
    let messages = chat_messages(&mut local.socket, local.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");
    let shown = show_run(&mut local.socket, run).await;
    assert_eq!(
        shown["status"],
        json!("waiting"),
        "no decision reached the Run"
    );

    // A barge-in while the Approval waits stops nothing and decides nothing.
    voice.send(json!({ "type": "barge_in" })).await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    let shown = show_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("waiting"), "the Run is not stopped");
    assert_eq!(approvals_in(&mut local.socket, None).await.len(), 1);

    // The User allows it on screen; the Computer runs the action, and the
    // Run resumes and its reply is spoken.
    allow_first_use(&mut local.socket, local.chat).await;
    let action = answer_next_action(&mut local.device, "voice-proof").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    let (_, seen) = voice.until("speaking").await;
    assert!(has_state(&seen, "thinking"), "{seen:?}");
    voice.until("done").await;
    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    assert!(approvals_in(&mut local.socket, None).await.is_empty());

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_keeps_an_existing_approval_wait_closed() {
    let (directory, running, _invite) = running().await;
    let (mut local, _upstream) = local_fixture(
        &running,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("All done now."),
        ],
    )
    .await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"), "{waiting}");
    let run = run_of_message(&mut local.socket, local.chat).await;
    assert_eq!(
        show_run(&mut local.socket, run).await["status"],
        json!("waiting")
    );

    // The page reloads or the network drops while the Approval still waits.
    voice.close().await;
    wait_for_slot(&running, &local.token, local.chat).await;

    // The new socket hydrates the waiting Run before it can accept words.
    let deadline = wait_deadline();
    let (mut reconnected, _) = loop {
        match connect_voice(&running, &local.token, local.chat).await {
            Ok(mut voice) => {
                let ready = voice.next().await;
                assert_eq!(ready.kind(), "ready", "{ready:?}");
                break (voice, ready.text().clone());
            }
            Err(refusal) if refusal.status() == StatusCode::TOO_MANY_REQUESTS => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the conversation slot never came free"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(refusal) => panic!("unexpected refusal: {}", refusal.status()),
        }
    };
    let (hydrated, _) = reconnected.until("waiting").await;
    assert_eq!(hydrated["kind"], json!("approval"), "{hydrated}");
    let (state, _) = reconnected.until("state").await;
    assert_eq!(state["state"], json!("waiting"), "{state}");

    // Speaking after the reconnect still decides nothing and sends nothing.
    reconnected.say(600).await;
    let (transcript, _) = reconnected.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    let (state, seen) = reconnected.until("state").await;
    assert_eq!(state["state"], json!("waiting"), "{seen:?}");
    let messages = chat_messages(&mut local.socket, local.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");
    assert_eq!(approvals_in(&mut local.socket, None).await.len(), 1);
    assert_eq!(
        show_run(&mut local.socket, run).await["status"],
        json!("waiting")
    );

    // The screen still owns the decision; when it allows the action, the
    // hydrated Run resumes and its reply reaches the reconnected listener.
    allow_first_use(&mut local.socket, local.chat).await;
    let action = answer_next_action(&mut local.device, "voice-proof").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    let (_, seen) = reconnected.until("speaking").await;
    assert!(has_state(&seen, "thinking"), "{seen:?}");
    reconnected.until("done").await;
    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");

    reconnected.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_start_waits_for_the_previous_transcript() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = local_fixture(&running, vec![text("The reply is ready.")]).await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;
    let (arrived, release) = upstream.hold_stt();

    voice.say(600).await;
    tokio::time::timeout_at(wait_deadline(), arrived.notified())
        .await
        .expect("the transcription request reached the Provider");
    voice
        .send(json!({ "type": "start", "mode": "hands_free" }))
        .await;
    let (error, _) = voice.until("error").await;
    assert_eq!(error["code"], json!("bad_request"), "{error}");
    assert_eq!(error["start_refused"], json!(true), "{error}");

    // The held first utterance still completes once its Provider answers.
    release.notify_one();
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    voice.until("done").await;
    let messages = chat_messages(&mut local.socket, local.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_transcription_is_acknowledged_without_a_message() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) =
        local_fixture(&running, vec![text("A reply nobody asked for.")]).await;
    upstream.set_transcript("");
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    voice.say(600).await;
    let (empty, _) = voice.until("transcript_empty").await;
    assert_eq!(empty["type"], json!("transcript_empty"), "{empty}");
    voice.send(json!({ "type": "ping" })).await;
    voice.until("pong").await;
    let messages = chat_messages(&mut local.socket, local.chat).await;
    assert!(
        user_messages(&messages).is_empty(),
        "an empty transcription sends no Message: {messages:?}"
    );

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_approval_event_does_not_race_the_transcript() {
    let (directory, running, _invite) = running().await;
    let (mut local, _upstream) = local_fixture(
        &running,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("All done now."),
        ],
    )
    .await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;
    let hold_record_events =
        neha_space::test_support::server::hold_voice_record_events_for_test(&running, local.chat);

    // A second real Run asks for an Approval while its record events are
    // still held out of the voice loop.
    submit(
        &mut local.socket,
        local.chat,
        "Please check the directory.",
        None,
    )
    .await;
    let deadline = wait_deadline();
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Approval never reached projected state"
        );
        if !approvals_in(&mut local.socket, None).await.is_empty()
            && neha_space::test_support::server::held_voice_record_events_for_test(
                &running, local.chat,
            ) > 0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // The voice transcript's final is handled while the wait event is still
    // queued. The decision-time projected-state merge must see the Approval
    // and send no Message, even though local wait bookkeeping was empty.
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"), "{waiting}");
    let messages = chat_messages(&mut local.socket, local.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");
    assert_eq!(approvals_in(&mut local.socket, None).await.len(), 1);

    drop(hold_record_events);
    let deadline = wait_deadline();
    while neha_space::test_support::server::held_voice_record_events_for_test(&running, local.chat)
        > 0
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the held record events never drained"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_main_reply_spoken_while_another_run_waits_is_not_dropped() {
    let (directory, running, _invite) = running().await;
    let (mut local, _upstream) = local_fixture(
        &running,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("B finished while A waited."),
            text("A is done."),
        ],
    )
    .await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    // Run A becomes the speaker, asks for an Approval, and waits.
    voice.say(600).await;
    voice.until("final_transcript").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"), "{waiting}");
    let summary = waiting["summary"].as_str().unwrap().to_owned();
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    wait_spoken(&mut voice, &format!("I need your approval: {summary}")).await;

    // Another main-lane Run B starts from a different client while A waits.
    // Waiting does not hold the Chat's lane, and B's reply must be spoken,
    // not dropped because A was the previously selected speaker.
    submit(
        &mut local.socket,
        local.chat,
        "Second request while the first waits.",
        None,
    )
    .await;
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(
        speaking["text"],
        json!("B finished while A waited."),
        "{speaking}"
    );

    // Resolving A's Approval returns the lane to A; its reply is spoken too.
    allow_first_use(&mut local.socket, local.chat).await;
    let action = answer_next_action(&mut local.device, "voice-proof").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!("A is done."), "{speaking}");
    voice.until("done").await;
    let messages = chat_messages(&mut local.socket, local.chat).await;
    assert_eq!(user_messages(&messages).len(), 2, "{messages:?}");

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_that_fails_after_audio_reports_tts_failed() {
    let (directory, running, _invite) = running().await;
    let (local, upstream) = local_fixture(
        &running,
        vec![text("This sentence breaks after it starts.")],
    )
    .await;
    upstream.fail_speech_after_first_chunk();
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (error, _) = voice.until("error").await;
    assert_eq!(error["code"], json!("tts_failed"), "{error}");
    voice.until("done").await;

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_is_answered_by_voice() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = local_fixture(
        &running,
        vec![
            tool(
                "ask_user",
                json!({"text": "Which one?", "options": ["Alpha", "Beta"]}),
            ),
            text("Beta it is done."),
        ],
    )
    .await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("question"), "{waiting}");
    assert_eq!(waiting["summary"], json!("Which one?"));
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    let run = run_of_message(&mut local.socket, local.chat).await;

    // The answer picks the matching option; the Run resumes and speaks.
    upstream.set_transcript("beta");
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("beta"));
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("thinking"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!("Beta it is done."));
    voice.until("done").await;
    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    let questions = command(
        &mut local.socket,
        Id::new(),
        CommandCall::QuestionList {
            conversation: local.chat,
        },
    )
    .await;
    let decided = questions
        .as_array()
        .unwrap()
        .iter()
        .find(|question| question["run"] == json!(run))
        .expect("the question");
    assert_eq!(decided["decision"]["kind"], json!("answered"));
    assert_eq!(decided["decision"]["option"], json!(1), "{decided}");
    // The request and the answer are the only Messages from the person.
    let messages = chat_messages(&mut local.socket, local.chat).await;
    let texts = texts_of(&messages);
    assert!(
        texts.contains(&"beta") && texts.contains(&"Beta it is done."),
        "the answer and the reply are ordinary Messages: {texts:?}"
    );
    assert_eq!(user_messages(&messages).len(), 2, "{texts:?}");
    let spoken = upstream.speech_inputs();
    assert!(
        spoken.iter().any(|input| input == "Beta it is done."),
        "{spoken:?}"
    );
    assert!(
        spoken
            .iter()
            .all(|input| !input.contains("Which one?") && !input.starts_with("I need")),
        "a Question adds no spoken brief: {spoken:?}"
    );

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_multi_select_question_is_answered_by_voice_text_alone() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = local_fixture(
        &running,
        vec![
            tool(
                "ask_user",
                json!({"text": "Which checks?", "options": ["Alpha", "Beta", "Gamma"], "multi": true}),
            ),
            text("Beta noted."),
        ],
    )
    .await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("question"), "{waiting}");
    assert_eq!(waiting["summary"], json!("Which checks?"));
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    let run = run_of_message(&mut local.socket, local.chat).await;

    // Speaking an option label answers a multi-select Question with the
    // words alone, never a single option index invalid for it.
    upstream.set_transcript("beta");
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("beta"));
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("thinking"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!("Beta noted."));
    voice.until("done").await;
    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    let questions = command(
        &mut local.socket,
        Id::new(),
        CommandCall::QuestionList {
            conversation: local.chat,
        },
    )
    .await;
    let decided = questions
        .as_array()
        .unwrap()
        .iter()
        .find(|question| question["run"] == json!(run))
        .expect("the question");
    assert_eq!(decided["decision"]["kind"], json!("answered"), "{decided}");
    assert_eq!(decided["decision"]["text"], json!("beta"), "{decided}");
    assert_eq!(decided["decision"]["option"], Value::Null, "{decided}");
    assert_eq!(decided["decision"]["options"], Value::Null, "{decided}");
    assert_eq!(decided["decision"]["answers"], Value::Null, "{decided}");
    let spoken = upstream.speech_inputs();
    assert!(
        spoken.iter().any(|input| input == "Beta noted."),
        "{spoken:?}"
    );
    assert!(
        spoken
            .iter()
            .all(|input| !input.contains("Which checks?") && !input.starts_with("I need")),
        "a Question adds no spoken brief: {spoken:?}"
    );

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_that_runs_long_is_announced_as_working() {
    let (directory, running, _invite, clock) = running_with_clock().await;
    let (mut local, upstream) = local_fixture(
        &running,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("Finished the shell work."),
        ],
    )
    .await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"));
    let summary = waiting["summary"].as_str().unwrap().to_owned();
    let (waiting_state, _) = voice.until("state").await;
    assert_eq!(waiting_state["state"], json!("waiting"));
    wait_spoken(&mut voice, &format!("I need your approval: {summary}")).await;
    // The action is held before it reaches the Computer, so it runs longer
    // than the announce delay.
    let pause = neha_space::test_support::server::pause_writer_for_test(local.computer);
    allow_first_use(&mut local.socket, local.chat).await;
    let wait = wait_for_deadline_within(&clock, Duration::from_secs(2)).await;
    clock.advance(wait);
    let state = loop {
        let (state, seen) = voice.until("state").await;
        if state["state"] == json!("working") {
            break (state, seen);
        }
    };
    assert_eq!(state.0["detail"], json!("shell"), "{:?}", state.1);
    // The long tool gets one spoken transition, then the working state
    // returns with its detail instead of falling to thinking.
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!("Still on it — one moment."));
    let seq = speaking["seq"].as_u64().expect("a sequence number") as u32;
    let (end, audio) = voice.until("audio_end").await;
    assert_eq!(end["seq"], json!(seq));
    assert_eq!(audio_log(&audio), vec![(seq, 2), (seq, 2)]);
    let (working, _) = voice.until("state").await;
    assert_eq!(working["state"], json!("working"));
    assert_eq!(working["detail"], json!("shell"));
    assert!(
        upstream
            .speech_inputs()
            .iter()
            .any(|input| input == "Still on it — one moment."),
        "{:?}",
        upstream.speech_inputs()
    );
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the writer holds the action");
    pause.release();
    let action = answer_next_action(&mut local.device, "voice-proof").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!("Finished the shell work."));
    voice.until("done").await;

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_tool_transition_and_brief_speak_the_chinese_locale() {
    let (directory, running, _invite, clock) = running_with_clock().await;
    let (mut local, upstream) = local_fixture(
        &running,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("Finished the shell work."),
        ],
    )
    .await;
    let query = format!("chat={}&locale=zh-CN", local.chat);
    let (mut voice, _) = open_voice_query(&running, &local.token, &query).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"));
    let summary = waiting["summary"].as_str().unwrap().to_owned();
    let (waiting_state, _) = voice.until("state").await;
    assert_eq!(waiting_state["state"], json!("waiting"));
    let brief = format!("我需要你的批准：{summary}");
    wait_spoken(&mut voice, &brief).await;
    assert!(
        upstream.speech_inputs().iter().any(|input| input == &brief),
        "{:?}",
        upstream.speech_inputs()
    );

    let pause = neha_space::test_support::server::pause_writer_for_test(local.computer);
    allow_first_use(&mut local.socket, local.chat).await;
    let wait = wait_for_deadline_within(&clock, Duration::from_secs(2)).await;
    clock.advance(wait);
    let state = loop {
        let (state, seen) = voice.until("state").await;
        if state["state"] == json!("working") {
            break (state, seen);
        }
    };
    assert_eq!(state.0["detail"], json!("shell"), "{:?}", state.1);
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!("正在处理，稍等几秒。"));
    let seq = speaking["seq"].as_u64().expect("a sequence number") as u32;
    let (end, audio) = voice.until("audio_end").await;
    assert_eq!(end["seq"], json!(seq));
    assert_eq!(audio_log(&audio), vec![(seq, 2), (seq, 2)]);
    let (working, _) = voice.until("state").await;
    assert_eq!(working["state"], json!("working"));
    assert_eq!(working["detail"], json!("shell"));
    assert!(
        upstream
            .speech_inputs()
            .iter()
            .any(|input| input == "正在处理，稍等几秒。"),
        "{:?}",
        upstream.speech_inputs()
    );

    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the writer holds the action");
    pause.release();
    let action = answer_next_action(&mut local.device, "voice-proof").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!("Finished the shell work."));
    voice.until("done").await;

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_barge_in_during_a_long_tool_leaves_the_run_alive() {
    let (directory, running, _invite, clock) = running_with_clock().await;
    let (mut local, _upstream) = local_fixture(
        &running,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("Finished the shell work."),
        ],
    )
    .await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"));
    let summary = waiting["summary"].as_str().unwrap().to_owned();
    let (waiting_state, _) = voice.until("state").await;
    assert_eq!(waiting_state["state"], json!("waiting"));
    wait_spoken(&mut voice, &format!("I need your approval: {summary}")).await;

    let pause = neha_space::test_support::server::pause_writer_for_test(local.computer);
    allow_first_use(&mut local.socket, local.chat).await;
    let wait = wait_for_deadline_within(&clock, Duration::from_secs(2)).await;
    clock.advance(wait);
    let state = loop {
        let (state, seen) = voice.until("state").await;
        if state["state"] == json!("working") {
            break (state, seen);
        }
    };
    assert_eq!(state.0["detail"], json!("shell"), "{:?}", state.1);
    wait_spoken(&mut voice, "Still on it — one moment.").await;
    let (working, _) = voice.until("state").await;
    assert_eq!(working["state"], json!("working"));
    assert_eq!(working["detail"], json!("shell"));

    // Interrupt the working Bot: only the speech stops; the Run keeps running.
    voice.send(json!({ "type": "barge_in" })).await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));
    let run = run_of_message(&mut local.socket, local.chat).await;
    assert_eq!(
        show_run(&mut local.socket, run).await["status"],
        json!("running"),
        "a barge-in during a tool does not cancel the Run"
    );

    // The working state returns while the tool is still running, and this
    // turn's transition is not spoken a second time.
    let wait = wait_for_deadline_within(&clock, Duration::from_secs(2)).await;
    clock.advance(wait);
    let (working, _) = voice.until("state").await;
    assert_eq!(working["state"], json!("working"));
    assert_eq!(working["detail"], json!("shell"));
    voice.send(json!({ "type": "ping" })).await;
    let (_, after) = voice.until("pong").await;
    assert!(
        after.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value) if value["type"] == "speaking"
        )),
        "the transition is spoken once per turn: {after:?}"
    );

    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the writer holds the action");
    pause.release();
    let action = answer_next_action(&mut local.device, "voice-proof").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!("Finished the shell work."));
    voice.until("done").await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        json!("succeeded")
    );

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_tool_started_after_spoken_text_still_speaks_the_transition() {
    use neha::record::EventKind;
    use neha_model_client::test_support::ScriptedReply as WireReply;

    let (directory, running, _invite, clock) = running_with_clock().await;
    let pre_tool_line = "Let me read that file for you.";
    // The trailing blank lets the sentence splitter complete the pre-tool
    // sentence while the reply is still streaming toward its tool call.
    let pre_tool = format!("{pre_tool_line} ");
    let transition = "Still on it — one moment.";
    let reply = "The file says hello.";
    let (mut local, upstream) = local_fixture_wire(
        &running,
        vec![
            // Answer the machine's one first-use card up front so the read
            // tool in the timed turn runs under Standard without a card.
            WireReply::tool("read_file", json!({"path": "warmup.txt"})),
            WireReply::text("Warmup done."),
            // One model reply streams text and then calls an unapproved read
            // tool in the same turn.
            WireReply::text_and_tool("read_file", json!({"path": "notes.txt"}), pre_tool),
            WireReply::text(reply),
        ],
    )
    .await;

    let warm = run_of(&submit(&mut local.socket, local.chat, "warm up", None).await);
    allow_first_use(&mut local.socket, local.chat).await;
    let warm_action = answer_next_action(&mut local.device, "warmup").await;
    assert_eq!(
        warm_action,
        WireAction::ReadFile {
            path: "warmup.txt".to_owned(),
            offset: None,
            limit: None,
        }
    );
    assert_eq!(
        wait_run(&mut local.socket, warm).await["status"],
        json!("succeeded")
    );

    let action_pause = neha_space::test_support::server::pause_writer_for_test(local.computer);
    let (_second_chunk_arrived, release_speech) = upstream.hold_speech_after_first_chunk();
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(pre_tool_line));
    tokio::time::timeout(Duration::from_secs(5), action_pause.reached())
        .await
        .expect("the read action reaches the computer writer");
    let messages = chat_messages(&mut local.socket, local.chat).await;
    let run: Id = serde_json::from_value(
        messages
            .iter()
            .rev()
            .find(|message| {
                message["author"]["kind"] == json!("user")
                    && message["text"] == json!("hello from the recording")
            })
            .expect("the voice transcript message")["run"]
            .clone(),
    )
    .unwrap();
    {
        let events = live_record(&running).await;
        assert!(
            events.iter().any(|event| {
                event.kind == EventKind::ActionStarted
                    && event.data["run"] == json!(run)
                    && event.data["tool"] == json!("read_file")
            }),
            "the read_file action started: {events:?}"
        );
    }
    // The working timer fires while the pre-tool text is still speaking: its
    // transition must wait for the speech to drain.
    let wait = wait_for_deadline_within(&clock, Duration::from_secs(2)).await;
    clock.advance(wait);
    wait_until(|| clock.unpolled_fired() == 0).await;
    assert!(
        !upstream
            .speech_inputs()
            .iter()
            .any(|input| input == transition),
        "no transition is spoken over the running sentence: {:?}",
        upstream.speech_inputs()
    );

    // Releasing the speech re-arms the timer: the transition is spoken once
    // and the listener returns to working with the tool's detail.
    release_speech.notify_one();
    let wait = wait_for_deadline_within(&clock, Duration::from_secs(2)).await;
    clock.advance(wait);
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(transition));
    let seq = speaking["seq"].as_u64().expect("a sequence number") as u32;
    let (end, audio) = voice.until("audio_end").await;
    assert_eq!(end["seq"], json!(seq));
    assert_eq!(audio_log(&audio), vec![(seq, 2), (seq, 2)]);
    let (working, _) = voice.until("state").await;
    assert_eq!(working["state"], json!("working"));
    assert_eq!(working["detail"], json!("read_file"));
    assert_eq!(
        upstream.speech_inputs(),
        vec![pre_tool_line.to_owned(), transition.to_owned()],
        "the transition is spoken once per user utterance"
    );

    // Releasing the tool lets the Run answer with its second scripted reply.
    action_pause.release();
    let action = answer_next_action(&mut local.device, "hello from the file").await;
    assert_eq!(
        action,
        WireAction::ReadFile {
            path: "notes.txt".to_owned(),
            offset: None,
            limit: None,
        }
    );
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(reply));
    voice.until("done").await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        json!("succeeded")
    );
    assert_eq!(
        upstream.speech_inputs(),
        vec![
            pre_tool_line.to_owned(),
            transition.to_owned(),
            reply.to_owned(),
        ],
        "the reply follows the one transition"
    );

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_work_cancels_the_active_run() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["This is the first sentence, and it is long enough.", " "]);
    let (_arrived, _release) = fixture.upstream.hold_reply_after(1);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1));
    voice.until("audio_end").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("thinking"), "{state}");
    voice.send(json!({ "type": "stop_work" })).await;
    let (state, seen) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"), "{seen:?}");
    voice.send(json!({ "type": "ping" })).await;
    let (_, after) = voice.until("pong").await;
    assert!(
        after
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _))),
        "no audio follows stop_work: {after:?}"
    );

    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");
    let run: Id = serde_json::from_value(messages[0]["run"].clone()).unwrap();
    let shown = wait_status(&mut fixture.socket, run, "cancelled").await;
    assert_eq!(shown["status"], json!("cancelled"), "{shown}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_work_cancels_a_run_that_waits_on_the_screen() {
    let (directory, running, _invite) = running().await;
    let (mut local, _upstream) = local_fixture(
        &running,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("All done now."),
        ],
    )
    .await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"));
    let summary = waiting["summary"].as_str().unwrap().to_owned();
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    wait_spoken(&mut voice, &format!("I need your approval: {summary}")).await;
    let run = run_of_message(&mut local.socket, local.chat).await;

    voice.send(json!({ "type": "stop_work" })).await;
    loop {
        let (state, _) = voice.until("state").await;
        if state["state"] == json!("listening") {
            break;
        }
    }
    let shown = wait_status(&mut local.socket, run, "cancelled").await;
    assert_eq!(shown["status"], json!("cancelled"), "{shown}");
    let messages = chat_messages(&mut local.socket, local.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn cascade_stop_work_does_not_stop_a_subagent_run() {
    let (directory, running, _invite) = running().await;
    let (mut local, _upstream, _parent_gates, child_gates, recorded) = local_subagent_fixture(
        &running,
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find 42"}),
            ),
            text("Parent finished."),
        ],
        vec![hold("Child found 42.")],
    )
    .await;
    let (mut voice, _) = open_voice(&running, &local.token, local.chat).await;

    send_chat_message(
        &mut local.socket,
        local.chat,
        "Research 42 in the background.",
    )
    .await;
    let parent = run_of_message(&mut local.socket, local.chat).await;
    let child = {
        let deadline = wait_deadline();
        loop {
            let found = {
                let state = running.test_fields().state.read().unwrap();
                state
                    .runs
                    .values()
                    .find(|run| run.chat == local.chat && run.subagent.is_some())
                    .map(|run| run.id)
            };
            if let Some(child) = found {
                break child;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no Subagent Run appeared"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    wait_until(|| recorded.lock().unwrap().len() >= 3).await;
    let parent = wait_status(&mut local.socket, parent, "succeeded").await;
    assert_eq!(parent["status"], json!("succeeded"), "{parent}");

    voice.send(json!({ "type": "stop_work" })).await;
    // The ping is handled after stop_work finishes, so the pong proves every
    // RunStop it queued has been applied (stale state frames may precede it).
    voice.send(json!({ "type": "ping" })).await;
    voice.until("pong").await;
    let child_view = show_run(&mut local.socket, child).await;
    assert_eq!(
        child_view["status"],
        json!("running"),
        "stop_work must not stop a Subagent Run: {child_view}"
    );

    child_gates[0].open();
    let child_view = wait_status(&mut local.socket, child, "succeeded").await;
    assert_eq!(child_view["status"], json!("succeeded"), "{child_view}");

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn credential_and_control_waits_speak_their_summary() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    use neha::record::{Author, Event, EventKind};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    let event = |offset: i64, kind: EventKind, data: Value| Event {
        seq: Seq::from_i64(3_000_000 + offset).unwrap(),
        kind,
        version: 1,
        at: Timestamp::now(),
        author: Author::Bot(fixture.bot),
        acting: None,
        command: None,
        data,
    };
    let credential = Id::new();
    neha_space::test_support::server::broadcast(
        &fixture.running,
        &[
            event(
                1,
                EventKind::RunQueued,
                json!({"run": credential, "chat": fixture.chat}),
            ),
            event(
                2,
                EventKind::VaultRequested,
                json!({
                    "run": credential,
                    "chat": fixture.chat,
                    "name": "GitHub token",
                }),
            ),
        ],
    );
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("credential"), "{waiting}");
    let summary = waiting["summary"].as_str().unwrap().to_owned();
    assert_eq!(summary, "The Bot needs a credential: GitHub token.");
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    let brief = "I need a credential on the card: GitHub token.".to_owned();
    wait_spoken(&mut voice, &brief).await;
    assert!(
        fixture
            .upstream
            .speech_inputs()
            .iter()
            .any(|input| input == &brief),
        "{:?}",
        fixture.upstream.speech_inputs()
    );
    assert!(
        fixture
            .upstream
            .speech_inputs()
            .iter()
            .all(|input| !input.contains("The Bot needs a credential")),
        "the engine's own credential sentence is not read back: {:?}",
        fixture.upstream.speech_inputs()
    );

    let control = Id::new();
    neha_space::test_support::server::broadcast(
        &fixture.running,
        &[
            event(
                3,
                EventKind::RunQueued,
                json!({"run": control, "chat": fixture.chat}),
            ),
            event(
                4,
                EventKind::RunWaiting,
                json!({
                    "run": control,
                    "chat": fixture.chat,
                    "text": "Allow the screen control?",
                }),
            ),
        ],
    );
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("control_request"), "{waiting}");
    let summary = waiting["summary"].as_str().unwrap().to_owned();
    let brief = format!("I need you to take control: {summary}");
    wait_spoken(&mut voice, &brief).await;
    assert!(
        fixture
            .upstream
            .speech_inputs()
            .iter()
            .any(|input| input == &brief),
        "{:?}",
        fixture.upstream.speech_inputs()
    );

    // A wait the screen owns stays a wait; the voice socket never decides it.
    voice.send(json!({ "type": "barge_in" })).await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_cosyvoice_session_falls_back_to_the_speech_endpoint_once_per_turn() {
    let fixture = fixture(&["whisper-1"], &["cosyvoice-v2"]).await;
    fixture
        .upstream
        .set_reply(&["One sentence that is long enough. Two sentences are long enough too."]);
    fixture.upstream.fail_cosyvoice();
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["tts_wire"], json!("cosyvoice"));
    assert_eq!(ready["tts"], json!("cosyvoice-v2"));

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (_, seen) = voice.until("done").await;
    assert_eq!(
        audio_log(&seen),
        vec![(1, 2), (1, 2), (2, 2), (2, 2)],
        "{seen:?}"
    );
    // One connection/task failed, then the same turn's remaining sentences
    // used the speech endpoint; only the endpoint's audio was billed.
    assert_eq!(fixture.upstream.cosyvoice_connections(), 1);
    assert_eq!(fixture.upstream.cosyvoice_run_tasks(), 1);
    assert_eq!(fixture.upstream.cosyvoice_tasks(), 1);
    assert!(fixture.upstream.cosyvoice_continue_tasks() >= 1);
    assert_eq!(fixture.upstream.speech_inputs().len(), 2);
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(speech.len(), 2, "a failed session bills nothing: {rows:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cosyvoice_turn_uses_one_connection_and_task_for_a_multi_sentence_reply() {
    let fixture = fixture(&["whisper-1"], &["cosyvoice-v2"]).await;
    let first = "The first sentence is long enough to be spoken first.";
    let second = "The second sentence is long enough to be spoken second.";
    let third = "The third sentence is long enough to be spoken third.";
    let reply = format!("{first} {second} {third}");
    fixture.upstream.set_reply(&[reply.as_str()]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["tts_wire"], json!("cosyvoice"));

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (_, seen) = voice.until("done").await;
    assert_eq!(
        spoken_texts(&seen),
        vec![first.to_owned(), second.to_owned(), third.to_owned()]
    );
    assert_eq!(
        audio_log(&seen),
        vec![(1, 2), (1, 2), (2, 2), (2, 2), (3, 2), (3, 2)],
        "the provider audio reaches the listener in sentence order"
    );

    assert_eq!(fixture.upstream.cosyvoice_connections(), 1);
    assert_eq!(fixture.upstream.cosyvoice_run_tasks(), 1);
    assert_eq!(fixture.upstream.cosyvoice_continue_tasks(), 3);
    assert!(fixture.upstream.speech_inputs().is_empty());
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(speech.len(), 3, "{rows:?}");
    assert!(speech.iter().all(|row| row.model_name == "cosyvoice-v2"));

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_pcm_http_sentence_retries_mp3_once_and_announces_the_format() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let reply = "A sentence that is long enough to speak.";
    fixture.upstream.set_reply(&[reply]);
    fixture.upstream.refuse_speech_formats(&["pcm"]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    voice
        .send(json!({
            "type": "client_info",
            "aec_active": false,
            "audio_formats": ["pcm", "mp3"],
        }))
        .await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (speaking, before_speaking) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(reply));
    assert!(
        before_speaking
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _)))
    );
    let (format, before_audio) = voice.until("audio_format").await;
    assert_eq!(format["format"], json!("mp3"));
    assert!(
        before_audio
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _))),
        "audio_format is sent before the first mp3 binary frame: {before_audio:?}"
    );
    let (_, audio) = voice.until("audio_end").await;
    assert_eq!(audio_log(&audio), vec![(1, 2), (1, 2)]);
    assert_eq!(
        audio_bytes(&audio),
        vec![(1, MP3_CHUNKS[0].to_vec()), (1, MP3_CHUNKS[1].to_vec()),],
        "the retried request's mp3 bytes reach the listener"
    );
    voice.until("done").await;

    assert_eq!(
        fixture.upstream.speech_formats(),
        vec!["pcm".to_owned(), "mp3".to_owned()],
        "one refused pcm attempt, then one mp3 retry"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(speech.len(), 1, "{rows:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_http_sentence_in_the_same_reply_uses_negotiated_mp3_without_retrying_pcm() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let first = "The first sentence is long enough to speak first.";
    let second = "The second sentence is long enough to speak second.";
    let first_chunk = format!("{first} ");
    fixture.upstream.set_reply(&[first_chunk.as_str(), second]);
    let (_held, release_reply) = fixture.upstream.hold_reply_after(1);
    fixture.upstream.refuse_speech_formats(&["pcm"]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    voice
        .send(json!({
            "type": "client_info",
            "aec_active": false,
            "audio_formats": ["pcm", "mp3"],
        }))
        .await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(first));
    let (format, _) = voice.until("audio_format").await;
    assert_eq!(format["format"], json!("mp3"));
    let (_, first_audio) = voice.until("audio_end").await;
    assert_eq!(audio_log(&first_audio), vec![(1, 2), (1, 2)]);

    release_reply.notify_one();
    let (second_speaking, between) = voice.until("speaking").await;
    assert_eq!(second_speaking["text"], json!(second));
    assert!(
        audio_formats(&between).is_empty(),
        "the second sentence reuses the announced mp3 format: {between:?}"
    );
    let (_, second_audio) = voice.until("audio_end").await;
    assert_eq!(audio_log(&second_audio), vec![(2, 2), (2, 2)]);
    voice.until("done").await;

    assert_eq!(
        fixture.upstream.speech_formats(),
        vec!["pcm".to_owned(), "mp3".to_owned(), "mp3".to_owned()],
        "the first sentence negotiated mp3; the second requested it directly"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(speech.len(), 2, "{rows:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_without_mp3_support_never_retries_pcm_as_mp3() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A sentence that is refused as PCM."]);
    fixture.upstream.refuse_speech_formats(&["pcm"]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (error, before) = voice.until("error").await;
    assert_eq!(error["code"], json!("tts_failed"), "{error}");
    assert!(audio_formats(&before).is_empty());
    assert!(
        before
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _))),
        "no audio succeeds for the refused sentence: {before:?}"
    );
    let (_, after) = voice.until("done").await;
    assert!(audio_log(&after).is_empty());

    assert_eq!(
        fixture.upstream.speech_formats(),
        vec!["pcm".to_owned()],
        "an old client without audio_formats never gets an mp3 request"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    assert!(
        rows.iter()
            .all(|row| row.call_kind != UsageCallKind::Speech),
        "a refused sentence writes no speech row: {rows:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_rate_limit_and_server_errors_never_retry_pcm_as_mp3() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A sentence refused before any audio."]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    voice
        .send(json!({
            "type": "client_info",
            "aec_active": false,
            "audio_formats": ["pcm", "mp3"],
        }))
        .await;

    for (status, expected_code) in [
        (401, "tts_failed"),
        (403, "tts_failed"),
        (429, "rate_limited"),
        (500, "tts_failed"),
    ] {
        fixture
            .upstream
            .refuse_speech_formats_with_status(&["pcm"], status);
        voice.say(600).await;
        voice.until("final_transcript").await;
        let (error, before) = voice.until("error").await;
        assert_eq!(
            error["code"],
            json!(expected_code),
            "status {status}: {error}"
        );
        assert!(
            before
                .iter()
                .all(|frame| !matches!(frame, Frame::Audio(_, _))),
            "status {status} produced no audio: {before:?}"
        );
        let (_, after) = voice.until("done").await;
        assert!(audio_log(&after).is_empty(), "status {status}");
    }
    assert_eq!(
        fixture.upstream.speech_formats(),
        vec![
            "pcm".to_owned(),
            "pcm".to_owned(),
            "pcm".to_owned(),
            "pcm".to_owned(),
        ],
        "401/403/429/5xx never retry as mp3 even when the client supports it"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    assert!(
        rows.iter()
            .all(|row| row.call_kind != UsageCallKind::Speech),
        "{rows:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cosyvoice_http_fallback_uses_negotiated_mp3_for_the_rest_of_the_turn() {
    let fixture = fixture(&["whisper-1"], &["cosyvoice-v2"]).await;
    let first = "The first sentence is long enough to speak first.";
    let second = "The second sentence is long enough to speak second.";
    let reply = format!("{first} {second}");
    fixture.upstream.set_reply(&[reply.as_str()]);
    fixture.upstream.fail_cosyvoice();
    fixture.upstream.refuse_speech_formats(&["pcm"]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["tts_wire"], json!("cosyvoice"));
    voice
        .send(json!({
            "type": "client_info",
            "aec_active": false,
            "audio_formats": ["pcm", "mp3"],
        }))
        .await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (format, before_format) = voice.until("audio_format").await;
    assert_eq!(format["format"], json!("mp3"));
    assert!(
        before_format
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _))),
        "audio_format precedes the fallback mp3 binary frame: {before_format:?}"
    );
    let (_, after_format) = voice.until("done").await;
    let mut frames = before_format;
    frames.extend(after_format);
    assert_eq!(
        spoken_texts(&frames),
        vec![first.to_owned(), second.to_owned()]
    );
    assert_eq!(audio_log(&frames), vec![(1, 2), (1, 2), (2, 2), (2, 2)]);
    assert!(audio_formats(&frames).is_empty());
    assert_eq!(audio_bytes(&frames)[0], (1, MP3_CHUNKS[0].to_vec()));
    assert_eq!(
        fixture.upstream.speech_formats(),
        vec!["pcm".to_owned(), "mp3".to_owned(), "mp3".to_owned()],
        "the turn's first fallback sentence negotiated mp3; its second requested it directly"
    );
    assert_eq!(fixture.upstream.cosyvoice_connections(), 1);
    assert_eq!(fixture.upstream.cosyvoice_run_tasks(), 1);
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(speech.len(), 2, "{rows:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_cosyvoice_turn_switches_back_to_pcm_after_an_mp3_fallback_turn() {
    let fixture = fixture(&["whisper-1"], &["cosyvoice-v2"]).await;
    let first = "The first reply falls back to mp3.";
    let second = "The second reply returns to pcm audio.";
    fixture.upstream.set_reply(&[first]);
    fixture.upstream.fail_cosyvoice();
    fixture.upstream.refuse_speech_formats(&["pcm"]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    voice
        .send(json!({
            "type": "client_info",
            "aec_active": false,
            "audio_formats": ["pcm", "mp3"],
        }))
        .await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (format, _) = voice.until("audio_format").await;
    assert_eq!(format["format"], json!("mp3"));
    voice.until("done").await;

    fixture.upstream.allow_cosyvoice();
    fixture.upstream.set_reply(&[second]);
    voice.say(600).await;
    voice.until("final_transcript").await;
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["text"], json!(second));
    let (format, before_audio) = voice.until("audio_format").await;
    assert_eq!(
        format["format"],
        json!("pcm"),
        "a new CosyVoice turn announces the switch back to pcm"
    );
    assert!(
        before_audio
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _)))
    );
    let (_, audio) = voice.until("audio_end").await;
    assert_eq!(audio_log(&audio), vec![(2, 2), (2, 2)]);
    assert_eq!(
        audio_bytes(&audio),
        vec![
            (2, SPEECH_CHUNKS[0].to_vec()),
            (2, SPEECH_CHUNKS[1].to_vec()),
        ]
    );
    voice.until("done").await;

    assert_eq!(
        fixture.upstream.speech_formats(),
        vec!["pcm".to_owned(), "mp3".to_owned()],
        "only the fallback turn used the HTTP endpoint"
    );
    assert_eq!(fixture.upstream.cosyvoice_connections(), 2);
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(speech.len(), 2, "{rows:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_over_the_audio_buffer_keeps_its_prefix_speaks_the_notice_and_drops_the_tail() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let first = "The first sentence is spoken in full.";
    let second = "The second sentence is long and will be truncated.";
    let third = "The third sentence is suppressed after truncation.";
    let opening = format!("{first} {second} ");
    fixture.upstream.set_reply(&[opening.as_str(), third]);
    fixture
        .upstream
        .set_speech_chunk_size_for(second, 600 * 1024);
    let (_first_arrived, release_first) = fixture.upstream.hold_speech_for(first);
    let (reply_held, release_reply) = fixture.upstream.hold_reply_after(1);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    tokio::time::timeout_at(wait_deadline(), reply_held.notified())
        .await
        .expect("the reply holds before its third sentence");
    wait_until(|| {
        fixture
            .upstream
            .speech_inputs()
            .iter()
            .any(|input| input == "The details are in the chat.")
    })
    .await;

    release_reply.notify_one();
    release_first.notify_one();
    let (_, frames) = voice.until("done").await;
    assert_eq!(
        spoken_texts(&frames),
        vec![first.to_owned(), "The details are in the chat.".to_owned(),],
        "the preserved prefix plays, then the notice; the dropped tail is silent"
    );
    assert_eq!(
        audio_log(&frames),
        vec![(1, 2), (1, 2), (3, 2), (3, 2)],
        "the notice is the last sentence after the preserved prefix"
    );
    assert!(audio_formats(&frames).is_empty());

    let inputs = fixture.upstream.speech_inputs();
    assert_eq!(inputs.len(), 3, "{inputs:?}");
    assert!(inputs.iter().any(|input| input == first));
    assert!(inputs.iter().any(|input| input == second));
    assert!(
        inputs
            .iter()
            .any(|input| input == "The details are in the chat.")
    );
    assert!(
        !inputs.iter().any(|input| input == third),
        "sentences after truncation are suppressed: {inputs:?}"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(speech.len(), 3, "no duplicated ledger rows: {rows:?}");
    let full_reply = format!("{opening}{third}");
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["hello from the recording", full_reply.as_str()],
        "the Chat Message keeps the full reply even when its speech is truncated"
    );

    fixture
        .upstream
        .set_reply(&["A fresh reply after truncation is spoken."]);
    voice.say(600).await;
    voice.until("final_transcript").await;
    let (fresh, _) = voice.until("speaking").await;
    assert_eq!(
        fresh["text"],
        json!("A fresh reply after truncation is spoken."),
        "the next reply clears the truncation state"
    );
    voice.until("done").await;

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn repeated_truncation_keeps_the_notice_once_and_aborts_a_preserved_task() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let first = "The first sentence is spoken in full.";
    let second = "The second sentence is held after its first chunk.";
    let third = "The third sentence triggers the first truncation.";
    let opening = format!("{first} {second} ");
    fixture.upstream.set_reply(&[opening.as_str(), third]);
    fixture
        .upstream
        .set_speech_chunk_size_for(second, 600 * 1024);
    fixture
        .upstream
        .set_speech_chunk_size_for(third, 700 * 1024);
    let (_first_arrived, release_first) = fixture.upstream.hold_speech_for(first);
    let (second_first_arrived, release_second_second) =
        fixture.upstream.hold_speech_after_first_chunk();
    let (_second_last_arrived, _second_release, second_dropped) =
        fixture.upstream.hold_speech_after_last_chunk();
    let (_reply_held, release_reply) = fixture.upstream.hold_reply_after(1);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    tokio::time::timeout_at(wait_deadline(), second_first_arrived.notified())
        .await
        .expect("the second sentence's first chunk arrives and its stream holds");
    release_reply.notify_one();
    wait_until(|| {
        fixture
            .upstream
            .speech_inputs()
            .iter()
            .any(|input| input == "The details are in the chat.")
    })
    .await;

    // The first truncation dropped the third sentence and queued one notice.
    // The preserved second sentence now sends its second chunk, overflows
    // again, and its still-streaming task is aborted while the notice stays
    // protected and queued.
    release_second_second.notify_one();
    tokio::time::timeout_at(wait_deadline(), second_dropped.notified())
        .await
        .expect("the second truncation aborts the preserved sentence's stream");
    release_first.notify_one();

    let (_, frames) = voice.until("done").await;
    assert_eq!(
        spoken_texts(&frames),
        vec![first.to_owned(), "The details are in the chat.".to_owned()],
        "the prefix plays and exactly one notice follows"
    );
    assert_eq!(
        audio_log(&frames),
        vec![(1, 2), (1, 2), (4, 2), (4, 2)],
        "the protected notice keeps its original sequence number"
    );
    assert!(audio_formats(&frames).is_empty());

    let inputs = fixture.upstream.speech_inputs();
    assert_eq!(inputs.len(), 4, "{inputs:?}");
    assert_eq!(
        inputs
            .iter()
            .filter(|input| input.as_str() == "The details are in the chat.")
            .count(),
        1,
        "the repeated truncation does not queue or synthesize a second notice: {inputs:?}"
    );
    assert!(inputs.iter().any(|input| input == first));
    assert!(inputs.iter().any(|input| input == second));
    assert!(inputs.iter().any(|input| input == third));
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(
        speech.len(),
        4,
        "every accepted sentence is billed once: {rows:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prewarmed_cosyvoice_task_hides_the_start_latency_from_the_first_sentence() {
    let fixture = fixture(&["whisper-1"], &["cosyvoice-v2"]).await;
    let chunks = ["The first part", " of the sentence is spoken here."];
    fixture.upstream.set_reply(&chunks);
    let (reply_held, release_reply) = fixture.upstream.hold_reply_after(1);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["tts_wire"], json!("cosyvoice"));

    voice.say(600).await;
    voice.until("final_transcript").await;
    tokio::time::timeout_at(wait_deadline(), reply_held.notified())
        .await
        .expect("the reply holds before its second chunk");
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.cosyvoice_started.notified(),
    )
    .await
    .expect("the prewarm connection starts its task while the reply is held");
    assert_eq!(fixture.upstream.cosyvoice_connections(), 1);
    assert_eq!(fixture.upstream.cosyvoice_run_tasks(), 1);
    assert_eq!(
        fixture.upstream.cosyvoice_continue_tasks(),
        0,
        "no sentence text reaches the provider before the reply completes"
    );

    release_reply.notify_one();
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(
        speaking["text"],
        json!("The first part of the sentence is spoken here.")
    );
    voice.until("done").await;
    assert_eq!(fixture.upstream.cosyvoice_connections(), 1);
    assert_eq!(fixture.upstream.cosyvoice_run_tasks(), 1);
    assert_eq!(fixture.upstream.cosyvoice_continue_tasks(), 1);
    assert!(fixture.upstream.speech_inputs().is_empty());

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_prewarm_retries_at_the_first_sentence_without_sticky_fallback() {
    let fixture = fixture(&["whisper-1"], &["cosyvoice-v2"]).await;
    fixture
        .upstream
        .set_reply(&["A first sentence long enough to speak. A second sentence long enough too."]);
    fixture.upstream.refuse_cosyvoice_connections(1);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["tts_wire"], json!("cosyvoice"));

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (_, seen) = voice.until("done").await;
    assert_eq!(
        spoken_texts(&seen),
        vec![
            "A first sentence long enough to speak.".to_owned(),
            "A second sentence long enough too.".to_owned(),
        ]
    );
    assert_eq!(
        fixture.upstream.cosyvoice_connections(),
        1,
        "the first sentence retried the refused prewarm connection"
    );
    assert_eq!(fixture.upstream.cosyvoice_run_tasks(), 1);
    assert_eq!(fixture.upstream.cosyvoice_continue_tasks(), 2);
    assert!(
        fixture.upstream.speech_inputs().is_empty(),
        "a prewarm failure does not stick the turn to HTTP"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_barge_in_closes_the_cosyvoice_socket_without_late_audio() {
    let fixture = fixture(&["whisper-1"], &["cosyvoice-v2"]).await;
    fixture
        .upstream
        .set_reply(&["This first sentence is long enough to be spoken. ", " "]);
    let (_held, release_reply) = fixture.upstream.hold_reply_after(1);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["tts_wire"], json!("cosyvoice"));

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(
        speaking["text"],
        json!("This first sentence is long enough to be spoken.")
    );
    let frame = voice.next().await;
    assert!(matches!(frame, Frame::Audio(1, _)), "{frame:?}");

    voice.send(json!({"type": "barge_in"})).await;
    // Frames already sent before the barge-in was processed may still
    // arrive; wait for the listening state that answers the barge-in.
    loop {
        let frame = voice.next().await;
        if matches!(&frame, Frame::Text(value) if value["type"] == "state" && value["state"] == "listening")
        {
            break;
        }
    }
    tokio::time::timeout_at(
        wait_deadline(),
        fixture.upstream.state.cosyvoice_closed.notified(),
    )
    .await
    .expect("a barge-in closes the CosyVoice socket");
    assert!(fixture.upstream.cosyvoice_closed_connections() >= 1);
    release_reply.notify_one();
    voice.send(json!({"type": "ping"})).await;
    let (_, after) = voice.until("pong").await;
    assert!(
        after
            .iter()
            .all(|frame| !matches!(frame, Frame::Audio(_, _))),
        "no audio follows a barge-in: {after:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cosyvoice_turn_pauses_and_reuses_its_connection_across_a_tool_step() {
    use neha_model_client::test_support::ScriptedReply as WireReply;

    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = local_fixture_wire_tts(
        &running,
        vec![
            WireReply::tool("read_file", json!({"path": "warmup.txt"})),
            WireReply::text("Warmup done."),
            WireReply::text_and_tool(
                "read_file",
                json!({"path": "notes.txt"}),
                "Let me read that file for you. ",
            ),
            WireReply::text("The file says hello."),
        ],
        &["cosyvoice-v2"],
    )
    .await;
    let owner = neha_space::test_support::server::authenticated(&running, &local.token)
        .await
        .account
        .id;
    let warm = run_of(&submit(&mut local.socket, local.chat, "warm up", None).await);
    allow_first_use(&mut local.socket, local.chat).await;
    let warm_action = answer_next_action(&mut local.device, "warmup").await;
    assert!(
        matches!(warm_action, WireAction::ReadFile { .. }),
        "{warm_action:?}"
    );
    assert_eq!(
        wait_run(&mut local.socket, warm).await["status"],
        json!("succeeded")
    );

    let (mut voice, ready) = open_voice(&running, &local.token, local.chat).await;
    assert_eq!(ready["tts_wire"], json!("cosyvoice"));
    voice.say(600).await;
    voice.until("final_transcript").await;
    let action = answer_next_action(&mut local.device, "hello from the file").await;
    assert!(matches!(action, WireAction::ReadFile { .. }), "{action:?}");
    let (_, seen) = voice.until("done").await;
    assert_eq!(
        spoken_texts(&seen),
        vec![
            "Let me read that file for you.".to_owned(),
            "The file says hello.".to_owned(),
        ]
    );
    assert_eq!(audio_log(&seen), vec![(1, 2), (1, 2), (2, 2), (2, 2)]);

    assert_eq!(upstream.cosyvoice_connections(), 1);
    assert_eq!(upstream.cosyvoice_run_tasks(), 2);
    assert_eq!(upstream.cosyvoice_continue_tasks(), 2);
    assert!(upstream.cosyvoice_finish_tasks() >= 1);
    assert!(upstream.speech_inputs().is_empty());
    let rows = ledger_rows(&running, owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(speech.len(), 2, "{rows:?}");

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_model_closes_the_conversation_with_an_error() {
    let no_stt = fixture(&[], &["tts-1"]).await;
    let mut voice = connect_voice(&no_stt.running, &no_stt.token, no_stt.chat)
        .await
        .unwrap();
    let (error, _) = voice.until("error").await;
    assert_eq!(error["code"], json!("no_model"), "{error}");
    let frame = voice.next().await;
    assert!(matches!(frame, Frame::Closed(Some((1000, _)))), "{frame:?}");
    drop(voice);
    shutdown(no_stt).await;

    let no_tts = fixture(&["whisper-1"], &[]).await;
    let mut voice = connect_voice(&no_tts.running, &no_tts.token, no_tts.chat)
        .await
        .unwrap();
    let (error, _) = voice.until("error").await;
    assert_eq!(error["code"], json!("no_tts"), "{error}");
    drop(voice);
    shutdown(no_tts).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quota_refusal_is_told_before_any_audio_is_transcribed() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let (member, member_token) = add_joined_member(&fixture.running, "Member").await;
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;
    let mut member_socket = open_socket(&fixture.running, &member_token).await;
    set_voice_realtime(&mut member_socket, Some(true)).await;
    let (_, member_chat, _) = hosted_bot(&mut member_socket).await;
    let (mut voice, _) = open_voice(&fixture.running, &member_token, member_chat).await;

    voice.send(json!({ "type": "start" })).await;
    let (error, _) = voice.until("error").await;
    assert_eq!(error["code"], json!("quota"), "{error}");
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));
    assert_eq!(
        fixture.upstream.stt_requests(),
        0,
        "a refused utterance reaches no Provider"
    );
    assert!(ledger_rows(&fixture.running, member).await.is_empty());

    voice.close().await;
    member_socket.close(None).await.ok();
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_conversation_releases_the_chat_and_its_runs_stop_streaming() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A reply that is long enough to speak."]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    voice.say(600).await;
    voice.until("done").await;
    voice.close().await;
    wait_for_slot(&fixture.running, &fixture.token, fixture.chat).await;

    // A message typed after the conversation ended runs an ordinary Run:
    // no spoken-reply style in its prompt, and the reply is the plain one.
    fixture
        .upstream
        .set_reply(&["A typed reply that is long enough to speak."]);
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "typed words", None).await);
    wait_run(&mut fixture.socket, run).await;
    let requests = fixture.upstream.chat_requests();
    let typed = requests.last().unwrap();
    let system = typed["messages"][0]["content"].as_str().unwrap();
    assert!(
        !system.contains("Voice conversation:"),
        "an ordinary Run keeps its prompt: {system}"
    );
    assert!(
        requests[0]["messages"][0]["content"]
            .as_str()
            .is_some_and(|system| system.contains("Voice conversation:")),
        "the voice Run had the style: {requests:?}"
    );
    let (voice_again, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    voice_again.close().await;
    wait_for_slot(&fixture.running, &fixture.token, fixture.chat).await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_waiting_runs_resolve_independently_and_voice_stays_closed() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    // Two Runs of this Chat ask on screen at once. A synthetic event pair
    // exercises the wait bookkeeping directly: the second wait replacing the
    // first used to make resolving the latest one clear every wait.
    use neha::record::{Author, Event, EventKind};
    use neha::seq::Seq;
    use neha::time::Timestamp;

    let first = Id::new();
    let second = Id::new();
    let event = |offset: i64, kind: EventKind, data: Value| Event {
        seq: Seq::from_i64(1_000_000 + offset).unwrap(),
        kind,
        version: 1,
        at: Timestamp::now(),
        author: Author::Bot(fixture.bot),
        acting: None,
        command: None,
        data,
    };
    let events = vec![
        event(
            1,
            EventKind::RunQueued,
            json!({"run": first, "chat": fixture.chat}),
        ),
        event(
            2,
            EventKind::RunQueued,
            json!({"run": second, "chat": fixture.chat}),
        ),
        event(
            3,
            EventKind::ApprovalRequested,
            json!({
                "run": first,
                "chat": fixture.chat,
                "approval": Id::new(),
                "summary": "the first approval",
            }),
        ),
        event(
            4,
            EventKind::ApprovalRequested,
            json!({
                "run": second,
                "chat": fixture.chat,
                "approval": Id::new(),
                "summary": "the second approval",
            }),
        ),
        event(
            5,
            EventKind::ApprovalDecided,
            json!({"run": second, "chat": fixture.chat}),
        ),
    ];
    neha_space::test_support::server::broadcast(&fixture.running, &events);

    let (first_wait, _) = voice.until("waiting").await;
    assert_eq!(first_wait["summary"], json!("the first approval"));
    let (second_wait, _) = voice.until("waiting").await;
    assert_eq!(second_wait["summary"], json!("the second approval"));
    // Resolving the second Run's approval removes only that entry; the Dock
    // is told the first Approval is still waiting.
    let (still_waiting, _) = voice.until("waiting").await;
    assert_eq!(
        still_waiting["summary"],
        json!("the first approval"),
        "resolving the latest wait must not clear the earlier one"
    );

    // The resolved Run ending as cancelled must not clear the remaining
    // wait's state either; a third Run's wait follows immediately.
    let third = Id::new();
    let later = vec![
        event(
            6,
            EventKind::RunFinished,
            json!({"run": second, "chat": fixture.chat, "status": "cancelled"}),
        ),
        event(
            7,
            EventKind::RunQueued,
            json!({"run": third, "chat": fixture.chat}),
        ),
        event(
            8,
            EventKind::ApprovalRequested,
            json!({
                "run": third,
                "chat": fixture.chat,
                "approval": Id::new(),
                "summary": "the third approval",
            }),
        ),
    ];
    neha_space::test_support::server::broadcast(&fixture.running, &later);
    let (third_wait, seen) = voice.until("waiting").await;
    assert_eq!(third_wait["summary"], json!("the third approval"));
    assert!(
        !has_state(&seen, "listening"),
        "the cancelled resolved Run must not return the Dock to listening while waits remain: {seen:?}"
    );

    // A silent stop is a terminal STT path too; it must not clear waiting.
    voice
        .send(json!({"type": "start", "mode": "hands_free"}))
        .await;
    voice.send(json!({"type": "stop"})).await;
    voice.send(json!({"type": "ping"})).await;
    let (_, seen) = voice.until("pong").await;
    assert!(
        !has_state(&seen, "listening"),
        "a silent utterance while an Approval waits must not return to listening: {seen:?}"
    );

    // Rejected audio is another terminal STT path; it also keeps waiting.
    voice
        .send(json!({"type": "start", "mode": "hands_free"}))
        .await;
    voice
        .socket
        .send(Message::Binary(vec![0_u8; 64 * 1024 + 1].into()))
        .await
        .unwrap();
    let (error, _) = voice.until("error").await;
    assert_eq!(error["code"], json!("bad_request"), "{error}");
    voice.send(json!({"type": "ping"})).await;
    let (_, seen) = voice.until("pong").await;
    assert!(
        !has_state(&seen, "listening"),
        "a rejected audio frame while an Approval waits must not return to listening: {seen:?}"
    );

    // A barge-in while any Approval still waits must not stop Runs.
    voice.send(json!({"type": "barge_in"})).await;
    let (state, _) = voice.until("state").await;
    assert_eq!(
        state["state"],
        json!("waiting"),
        "barge-in must not leave the waiting state while an Approval remains"
    );

    // A transcript that arrives now must not send a Message or decide the
    // remaining Approval.
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    voice.send(json!({"type": "ping"})).await;
    let _ = voice.until("pong").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert!(
        user_messages(&messages).is_empty(),
        "a transcript while an Approval waits must not send a Message: {messages:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_failure_does_not_fail_the_main_reply() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    use neha::record::{Author, Event, EventKind};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    let event = |offset: i64, kind: EventKind, data: Value| Event {
        seq: Seq::from_i64(2_000_000 + offset).unwrap(),
        kind,
        version: 1,
        at: Timestamp::now(),
        author: Author::Bot(fixture.bot),
        acting: None,
        command: None,
        data,
    };
    let subagent = Id::new();
    let main = Id::new();
    neha_space::test_support::server::broadcast(
        &fixture.running,
        &[
            event(
                1,
                EventKind::RunQueued,
                json!({
                    "run": subagent,
                    "chat": fixture.chat,
                    "origin": "subagent",
                    "subagent": Id::new(),
                }),
            ),
            event(
                2,
                EventKind::RunQueued,
                json!({"run": main, "chat": fixture.chat, "origin": "user"}),
            ),
            event(
                3,
                EventKind::RunFinished,
                json!({"run": subagent, "chat": fixture.chat, "status": "failed"}),
            ),
            event(
                4,
                EventKind::RunFinished,
                json!({"run": main, "chat": fixture.chat, "status": "succeeded"}),
            ),
        ],
    );
    let (_, seen) = voice.until("done").await;
    assert!(
        !seen
            .iter()
            .any(|frame| matches!(frame, Frame::Text(value) if value["type"] == "error")),
        "a failed Subagent must not fail the successful main reply: {seen:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_live_only_transcription_model_never_falls_back_to_the_wav_endpoint() {
    let mut fixture = fixture(&["qwen3-asr-flash-realtime"], &["tts-1"]).await;
    fixture.upstream.refuse_realtime();
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["stt"], json!("qwen3-asr-flash-realtime"));
    assert_eq!(ready["streaming_stt"], json!(true));

    voice.say(600).await;
    let (error, _) = voice.until("error").await;
    assert_eq!(
        error["code"],
        json!("stt_failed"),
        "a live-only Model has no HTTP fallback to try: {error}"
    );
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;
    assert_eq!(
        fixture.upstream.stt_requests(),
        0,
        "WAV audio must not be posted to a realtime-only transcription Model"
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert!(user_messages(&messages).is_empty(), "{messages:?}");
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    assert!(
        !rows
            .iter()
            .any(|row| row.call_kind == UsageCallKind::Transcribe),
        "a refused handshake bills nothing: {rows:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_barge_in_while_speech_waits_for_headers_bills_nothing() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A short reply that is spoken."]);
    let (arrived, release) = fixture
        .upstream
        .hold_speech_for("A short reply that is spoken.");
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the synthesis request reaches the speech endpoint");
    // The speech endpoint has not answered its headers yet; barge-in cancels
    // the attempt before it can be accepted and billed.
    voice.send(json!({"type": "barge_in"})).await;
    loop {
        let (state, _) = voice.until("state").await;
        if state["state"] == json!("listening") {
            break;
        }
    }
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(250)).await;
    voice.send(json!({"type": "ping"})).await;
    let (_, seen) = voice.until("pong").await;
    assert!(
        audio_log(&seen).is_empty(),
        "no audio arrives for the cancelled sentence: {seen:?}"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    assert!(
        !rows
            .iter()
            .any(|row| row.call_kind == UsageCallKind::Speech),
        "a sentence cancelled before the Provider answered is not billed: {rows:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_while_transcription_waits_releases_the_chat_and_writes_nothing() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let (arrived, release) = fixture.upstream.hold_stt();
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the transcription request reaches the recording endpoint");
    // The recording endpoint still holds its response while the listener
    // hangs up. The Chat's slot is released without waiting for the Provider.
    voice.close().await;
    wait_for_slot(&fixture.running, &fixture.token, fixture.chat).await;
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(250)).await;

    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert!(
        user_messages(&messages).is_empty(),
        "a late transcription after hang-up must not send a Message: {messages:?}"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    assert!(
        !rows
            .iter()
            .any(|row| row.call_kind == UsageCallKind::Transcribe),
        "a transcription aborted by hang-up bills nothing: {rows:?}"
    );

    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_during_a_realtime_handshake_releases_the_chat_and_writes_nothing() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    let (arrived, release) = fixture.upstream.hold_realtime();
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice
        .send(json!({"type": "start", "mode": "hands_free"}))
        .await;
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the realtime handshake reaches the Provider");
    // The handshake is still held; hanging up releases the Chat's slot
    // without waiting for the Provider's answer.
    voice.close().await;
    wait_for_slot(&fixture.running, &fixture.token, fixture.chat).await;
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(250)).await;

    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert!(user_messages(&messages).is_empty(), "{messages:?}");
    assert_eq!(
        fixture.upstream.stt_requests(),
        0,
        "a cancelled handshake falls back to no WAV upload"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    assert!(
        !rows
            .iter()
            .any(|row| row.call_kind == UsageCallKind::Transcribe),
        "a cancelled handshake bills nothing: {rows:?}"
    );

    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fallback_transcription_admits_its_own_quota_before_uploading() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    // Refuse the realtime STT connection immediately so the test exercises the
    // HTTP fallback quota check without waiting 5 s for `FINAL_WAIT`.
    fixture.upstream.refuse_realtime();
    let (member, member_token) = add_joined_member(&fixture.running, "Member").await;
    let mut member_socket = open_socket(&fixture.running, &member_token).await;
    set_voice_realtime(&mut member_socket, Some(true)).await;
    // The Member's own realtime-only Model is Personal (not counted against
    // the Space quota); the HTTP fallback is the Space's whisper-1.
    add_speech_models_as(
        &mut member_socket,
        &fixture.upstream.base_url,
        &["qwen3-asr-flash-realtime"],
        true,
    )
    .await;
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;
    let (_, member_chat, _) = hosted_bot(&mut member_socket).await;
    let (mut voice, ready) = open_voice(&fixture.running, &member_token, member_chat).await;
    assert_eq!(ready["stt"], json!("qwen3-asr-flash-realtime"));

    voice.say(600).await;
    let (error, _) = voice.until("error").await;
    assert_eq!(
        error["code"],
        json!("quota"),
        "the Space fallback's quota is admitted before WAV upload: {error}"
    );
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;
    assert_eq!(
        fixture.upstream.stt_requests(),
        0,
        "a refused fallback reaches no transcription endpoint"
    );
    let messages = chat_messages(&mut member_socket, member_chat).await;
    assert!(user_messages(&messages).is_empty(), "{messages:?}");
    assert!(
        ledger_rows(&fixture.running, member).await.is_empty(),
        "a refused fallback writes no ledger row"
    );

    voice.close().await;
    member_socket.close(None).await.ok();
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mid_utterance_realtime_error_falls_back_once_with_its_recording() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    fixture.upstream.fail_realtime_mid_utterance();
    fixture
        .upstream
        .set_reply(&["A short reply that is spoken."]);
    {
        let mut realtime = fixture.upstream.state.realtime.lock().unwrap();
        realtime.partial = "partial words".to_owned();
        realtime.final_text = "not reached".to_owned();
    }
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice
        .send(json!({"type": "start", "mode": "hands_free"}))
        .await;
    voice.send_pcm(pcm(600)).await;
    let (partial, _) = voice.until("partial_transcript").await;
    assert_eq!(partial["text"], json!("partial words"));
    // The adapter now emits Error followed by Closed while the utterance is
    // still recording; the HTTP fallback must be enabled once and survive.
    tokio::time::sleep(Duration::from_millis(300)).await;
    voice.send(json!({"type": "stop"})).await;
    let (transcript, _) =
        tokio::time::timeout(Duration::from_secs(5), voice.until("final_transcript"))
            .await
            .expect("the buffered recording still transcribes after the live error");
    assert_eq!(transcript["text"], json!("hello from the recording"));
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert!(
        user_messages(&messages)
            .iter()
            .any(|message| message["text"] == json!("hello from the recording")),
        "the recording fallback sends the ordinary Message: {messages:?}"
    );
    assert_eq!(
        fixture.upstream.stt_requests(),
        1,
        "the live error falls back to one WAV upload, not two"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let transcribe: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Transcribe)
        .collect();
    assert_eq!(
        transcribe.len(),
        1,
        "one fallback transcription is billed: {rows:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_voice_conversation_requires_the_voice_realtime_lab_and_closes_when_disabled() {
    let (directory, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let upstream = FakeUpstream::start().await;
    command(
        &mut socket,
        Id::new(),
        provider_add(upstream.base_url.clone()),
    )
    .await;
    add_speech_models(&mut socket, &upstream.base_url, &["whisper-1", "tts-1"]).await;
    let (_bot, chat, _computer) = hosted_bot(&mut socket).await;

    // Off by default: `/api/voice/session` rejects with 403 `feature_disabled`,
    // while `/api/voice/config` (shared with V1 dictation & V2 read-aloud) stays 200.
    let refused = match connect_voice(&running, &token, chat).await {
        Err(refused) => refused,
        Ok(_) => panic!("voice_realtime defaults to off"),
    };
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let body = String::from_utf8_lossy(refused.body().as_deref().unwrap_or_default());
    assert!(
        body.contains("feature_disabled"),
        "expected feature_disabled wire code, got: {body}"
    );
    let config_response = http_client()
        .get(format!("{}/api/voice/config", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(config_response.status(), StatusCode::OK);

    // Enabling the personal experimental feature admits the session.
    set_voice_realtime(&mut socket, Some(true)).await;
    let (mut voice, ready) = open_voice(&running, &token, chat).await;
    assert_eq!(ready["stt"], json!("whisper-1"));

    // Turning the experimental feature back off closes the live socket promptly.
    set_voice_realtime(&mut socket, None).await;
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(voice.next().await, Frame::Closed(_)) {
                return true;
            }
        }
    })
    .await
    .expect("disabling voice_realtime closes the live voice session");
    assert!(closed);

    socket.close(None).await.ok();
    running.shutdown().await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_or_unknown_frame_is_told_and_keeps_the_session() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice
        .socket
        .send(Message::Text("not json".into()))
        .await
        .unwrap();
    let (error, _) = voice.until("error").await;
    assert_eq!(error["code"], json!("bad_request"), "{error}");

    for frame in [
        json!({ "type": "no_such_frame" }),
        json!({ "type": "client_info" }),
        json!({ "type": "client_info", "aec_active": "yes" }),
    ] {
        voice.send(frame.clone()).await;
        let (error, _) = voice.until("error").await;
        assert_eq!(error["code"], json!("bad_request"), "{frame}: {error}");
    }

    voice.send(json!({ "type": "ping" })).await;
    let (_, seen) = voice.until("pong").await;
    assert!(
        seen.iter().all(|frame| !matches!(frame, Frame::Closed(_))),
        "a bad frame does not close the conversation: {seen:?}"
    );
    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_echo_transcript_is_dropped_without_a_message_or_run() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let reply = "The weather is sunny today.";
    fixture.upstream.set_reply(&[reply]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    let (speaking, _) = voice.until("speaking").await;
    let spoken = speaking["text"].as_str().unwrap().to_owned();
    assert_eq!(spoken, reply);
    voice.until("done").await;
    assert_eq!(
        texts_of(&chat_messages(&mut fixture.socket, fixture.chat).await).len(),
        2,
        "the first turn is one Message each way"
    );

    // The microphone hears the Bot's own sentence. Its transcript echoes what
    // was just spoken, so it is acknowledged as empty and never becomes a
    // Message or starts a Run.
    fixture.upstream.set_transcript(&spoken);
    voice.say(600).await;
    let (empty, seen) = voice.until("transcript_empty").await;
    assert_eq!(empty["type"], json!("transcript_empty"));
    assert!(
        seen.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value)
                if value["type"] == "final_transcript" || value["type"] == "error"
        )),
        "an echoed transcript sends no final transcript: {seen:?}"
    );
    voice.send(json!({ "type": "ping" })).await;
    let (_, after) = voice.until("pong").await;
    assert!(
        after.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value)
                if value["type"] == "final_transcript"
                    || value["type"] == "transcript_empty"
        )),
        "nothing follows the acknowledgement: {after:?}"
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");
    assert_eq!(
        messages.len(),
        2,
        "the echo adds no Message and so no new Run: {messages:?}"
    );

    // The next real utterance is transcribed and dispatched as usual.
    let next_words = "please check the mailbox";
    fixture.upstream.set_transcript(next_words);
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!(next_words));
    voice.until("done").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 2, "{messages:?}");
    assert!(
        messages
            .iter()
            .any(|message| message["author"]["kind"] == json!("user")
                && message["text"] == json!(next_words)),
        "{messages:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_streaming_partial_and_final_that_echo_the_bot_are_withheld() {
    let mut fixture = fixture(&["gpt-4o-mini-transcribe"], &["tts-1"]).await;
    let reply = "The weather is sunny today.";
    fixture.upstream.set_reply(&[reply]);
    {
        let mut realtime = fixture.upstream.state.realtime.lock().unwrap();
        realtime.partial = "hello".to_owned();
        realtime.final_text = "hello from the recording".to_owned();
    }
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    let appended = Arc::clone(&fixture.upstream.state.realtime_appended);
    voice
        .send(json!({ "type": "start", "mode": "hands_free" }))
        .await;
    voice.send_pcm(pcm(20)).await;
    let (partial, _) = voice.until("partial_transcript").await;
    assert_eq!(partial["text"], json!("hello"));
    voice.send_pcm(pcm(600)).await;
    voice.send(json!({ "type": "stop" })).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    let (speaking, _) = voice.until("speaking").await;
    let spoken = speaking["text"].as_str().unwrap().to_owned();
    voice.until("done").await;
    // Consume the first utterance's append wake-up before the second uses it.
    appended.notified().await;

    {
        let mut realtime = fixture.upstream.state.realtime.lock().unwrap();
        realtime.partial = spoken.clone();
        realtime.final_text = spoken.clone();
    }
    voice
        .send(json!({ "type": "start", "mode": "hands_free" }))
        .await;
    voice.send_pcm(pcm(20)).await;
    tokio::time::timeout_at(wait_deadline(), appended.notified())
        .await
        .expect("the realtime session received the appended audio");
    voice.send_pcm(pcm(600)).await;
    voice.send(json!({ "type": "stop" })).await;
    let (empty, seen) = voice.until("transcript_empty").await;
    assert_eq!(empty["type"], json!("transcript_empty"));
    assert!(
        seen.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value)
                if value["type"] == "partial_transcript"
                    || value["type"] == "final_transcript"
        )),
        "an echoed partial and final are withheld: {seen:?}"
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_reporting_active_aec_keeps_a_repeated_sentence() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let reply = "The weather is sunny today.";
    fixture.upstream.set_reply(&[reply]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (speaking, _) = voice.until("speaking").await;
    let spoken = speaking["text"].as_str().unwrap().to_owned();
    voice.until("done").await;

    // With echo cancellation active the listener may repeat the Bot's line.
    voice
        .send(json!({ "type": "client_info", "aec_active": true }))
        .await;
    fixture.upstream.set_transcript(&spoken);
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!(spoken));
    voice.until("done").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 2, "{messages:?}");
    assert!(
        messages
            .iter()
            .any(|message| message["author"]["kind"] == json!("user")
                && message["text"] == json!(spoken)),
        "{messages:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_before_stop_discards_the_audio_without_transcribing() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A reply after the cancel is spoken."]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice
        .send(json!({ "type": "start", "mode": "hands_free" }))
        .await;
    voice.send_pcm(pcm(600)).await;
    voice.send(json!({ "type": "cancel" })).await;
    voice.send(json!({ "type": "ping" })).await;
    let (_, seen) = voice.until("pong").await;
    assert!(
        seen.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value)
                if value["type"] == "final_transcript"
                    || value["type"] == "transcript_empty"
                    || value["type"] == "error"
        )),
        "cancel sends no transcript frame or error: {seen:?}"
    );
    assert_eq!(
        fixture.upstream.stt_requests(),
        0,
        "cancelled audio never reaches the transcription endpoint"
    );
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert!(user_messages(&messages).is_empty(), "{messages:?}");
    assert!(
        ledger_rows(&fixture.running, fixture.owner)
            .await
            .is_empty()
    );

    // The conversation stays usable after a cancel.
    fixture.upstream.set_transcript("after the cancel");
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("after the cancel"));
    voice.until("done").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_while_transcribing_drops_the_answer_without_a_message() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    fixture
        .upstream
        .set_reply(&["A reply after the cancel is spoken."]);
    let (arrived, release) = fixture.upstream.hold_stt();
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    tokio::time::timeout_at(wait_deadline(), arrived.notified())
        .await
        .expect("the transcription request reaches the recording endpoint");
    voice.send(json!({ "type": "cancel" })).await;
    voice.send(json!({ "type": "ping" })).await;
    let (_, seen) = voice.until("pong").await;
    assert!(
        seen.iter().all(|frame| !matches!(
            frame,
            Frame::Text(value)
                if value["type"] == "final_transcript"
                    || value["type"] == "transcript_empty"
        )),
        "a cancelled transcription sends no transcript frame: {seen:?}"
    );
    release.notify_one();
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert!(user_messages(&messages).is_empty(), "{messages:?}");
    assert!(
        ledger_rows(&fixture.running, fixture.owner)
            .await
            .is_empty()
    );

    fixture.upstream.set_transcript("after the cancel");
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("after the cancel"));
    voice.until("done").await;
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_query_selects_the_streaming_stt_cosyvoice_voice_and_language() {
    let fixture = fixture(
        &["gpt-4o-transcribe", "gpt-4o-mini-transcribe"],
        &["tts-1", "cosyvoice-v3.5-plus"],
    )
    .await;
    let config = voice_config(&fixture.running, &fixture.token).await;
    let (stt_provider, stt_model) = option_ids(&config["models"], "gpt-4o-mini-transcribe");
    let (tts_provider, tts_model) = option_ids(&config["tts"]["models"], "cosyvoice-v3.5-plus");
    {
        let mut realtime = fixture.upstream.state.realtime.lock().unwrap();
        realtime.partial = "hello".to_owned();
        realtime.final_text = "hello from the recording".to_owned();
    }
    fixture
        .upstream
        .set_reply(&["A selected voice speaks this sentence."]);
    let query = format!(
        "chat={}&stt_provider={stt_provider}&stt_model={stt_model}\
         &tts_provider={tts_provider}&tts_model={tts_model}&voice=longanyang&language=zh-CN",
        fixture.chat
    );
    let (mut voice, ready) = open_voice_query(&fixture.running, &fixture.token, &query).await;
    assert_eq!(ready["stt"], json!("gpt-4o-mini-transcribe"));
    assert_eq!(ready["streaming_stt"], json!(true));
    assert_eq!(ready["tts"], json!("cosyvoice-v3.5-plus"));
    assert_eq!(ready["tts_wire"], json!("cosyvoice"));

    voice
        .send(json!({ "type": "start", "mode": "hands_free" }))
        .await;
    voice.send_pcm(pcm(20)).await;
    let (partial, _) = voice.until("partial_transcript").await;
    assert_eq!(partial["text"], json!("hello"));
    voice.send_pcm(pcm(600)).await;
    voice.send(json!({ "type": "stop" })).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(
        speaking["text"],
        json!("A selected voice speaks this sentence.")
    );
    voice.until("done").await;

    let updates = fixture.upstream.realtime_updates();
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(
        updates[0]["session"]["input_audio_transcription"]["model"],
        json!("gpt-4o-mini-transcribe")
    );
    assert_eq!(
        updates[0]["session"]["input_audio_transcription"]["language"],
        json!("zh-CN")
    );
    let requests = fixture.upstream.cosyvoice_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(
        requests[0]["payload"]["model"],
        json!("cosyvoice-v3.5-plus")
    );
    assert_eq!(
        requests[0]["payload"]["parameters"]["voice"],
        json!("longanyang"),
        "the explicit voice lets CosyVoice v3.5 open its task"
    );
    assert!(
        fixture.upstream.speech_inputs().is_empty(),
        "the selected CosyVoice Model served the sentence, not the speech endpoint"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    assert!(
        rows.iter()
            .any(|row| row.call_kind == UsageCallKind::Transcribe
                && row.model_name == "gpt-4o-mini-transcribe"),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.call_kind == UsageCallKind::Speech
                && row.model_name == "cosyvoice-v3.5-plus"),
        "{rows:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_query_selects_an_http_stt_language_and_a_speech_voice() {
    let fixture = fixture(&["whisper-1", "gpt-4o-transcribe"], &["tts-1", "tts-1-hd"]).await;
    let config = voice_config(&fixture.running, &fixture.token).await;
    let (stt_provider, stt_model) = option_ids(&config["models"], "whisper-1");
    let (tts_provider, tts_model) = option_ids(&config["tts"]["models"], "tts-1-hd");
    fixture.upstream.set_transcript("hello from the recording");
    fixture
        .upstream
        .set_reply(&["A chosen HTTP voice speaks this sentence."]);
    let query = format!(
        "chat={}&stt_provider={stt_provider}&stt_model={stt_model}\
         &tts_provider={tts_provider}&tts_model={tts_model}&voice=nova&language=en",
        fixture.chat
    );
    let (mut voice, ready) = open_voice_query(&fixture.running, &fixture.token, &query).await;
    assert_eq!(ready["stt"], json!("whisper-1"));
    assert_eq!(ready["streaming_stt"], json!(false));
    assert_eq!(ready["tts"], json!("tts-1-hd"));
    assert_eq!(ready["tts_wire"], json!("http"));

    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    voice.until("done").await;

    let recordings = fixture.upstream.recordings();
    assert_eq!(recordings.len(), 1);
    assert!(
        multipart_has_field(&recordings[0].body, "language", "en"),
        "the language reaches the recording endpoint: {:?}",
        String::from_utf8_lossy(&recordings[0].body)
    );
    let speech = fixture.upstream.speech_requests();
    assert_eq!(speech.len(), 1, "{speech:?}");
    assert_eq!(speech[0].model, "tts-1-hd");
    assert_eq!(speech[0].voice.as_deref(), Some("nova"));
    assert_eq!(speech[0].input, "A chosen HTTP voice speaks this sentence.");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_http_voice_session_speaks_cartesia_sentences_and_bills_by_chars() {
    let mut fixture = fixture(&["whisper-1"], &[]).await;
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["sonic-3.6-2026-08-27"],
        ModelPricing {
            tts_per_million_chars: Some(65_000_000),
            ..ModelPricing::free()
        },
        false,
    )
    .await;
    // The whitespace between the sentences is what lets the splitter end the
    // first one: a period only breaks before whitespace or a line end.
    fixture.upstream.set_reply(&[
        "A sentence that is long enough to speak. ",
        "Another sentence that is long enough too.",
    ]);
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["tts"], json!("sonic-3.6-2026-08-27"));
    assert_eq!(ready["tts_wire"], json!("http"));

    voice.say(600).await;
    voice.until("final_transcript").await;
    voice.until("done").await;

    let speech = fixture.upstream.speech_requests();
    assert_eq!(speech.len(), 2, "{speech:?}");
    assert!(speech.iter().all(|request| {
        request.model == "sonic-3.6-2026-08-27"
            && request.voice.as_deref() == Some("db6b0ed5-d5d3-463d-ae85-518a07d3c2b4")
            && request.format == "pcm"
            && request.cartesia_version.as_deref() == Some("2026-08-14")
    }));
    let mut inputs = fixture.upstream.speech_inputs();
    inputs.sort();
    let mut expected_inputs = vec![
        "A sentence that is long enough to speak.".to_owned(),
        "Another sentence that is long enough too.".to_owned(),
    ];
    expected_inputs.sort();
    assert_eq!(inputs, expected_inputs);

    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(speech.len(), 2, "{rows:?}");
    assert!(speech.iter().all(|row| {
        row.model_name == "sonic-3.6-2026-08-27"
            && row.pricing_status == neha::usage::PricingStatus::Priced
            && row.bot_id == Some(fixture.bot)
    }));
    let mut expected_costs: Vec<u64> = expected_inputs
        .iter()
        .map(|input| u64::try_from(input.chars().count()).unwrap() * 65)
        .collect();
    expected_costs.sort_unstable();
    let mut actual_costs: Vec<u64> = speech.iter().map(|row| row.cost_micro_usd).collect();
    actual_costs.sort_unstable();
    assert_eq!(actual_costs, expected_costs, "65 micro-USD per character");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cartesia_barge_in_while_speech_waits_for_headers_bills_nothing() {
    let mut fixture = fixture(&["whisper-1"], &[]).await;
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["sonic-3.6-2026-08-27"],
        ModelPricing {
            tts_per_million_chars: Some(65_000_000),
            ..ModelPricing::free()
        },
        false,
    )
    .await;
    fixture
        .upstream
        .set_reply(&["A short reply that is spoken."]);
    let (arrived, release) = fixture
        .upstream
        .hold_speech_for("A short reply that is spoken.");
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    tokio::time::timeout(Duration::from_secs(5), arrived.notified())
        .await
        .expect("the Cartesia synthesis request reaches the endpoint");
    voice.send(json!({"type": "barge_in"})).await;
    loop {
        let (state, _) = voice.until("state").await;
        if state["state"] == json!("listening") {
            break;
        }
    }
    release.notify_one();
    tokio::time::sleep(Duration::from_millis(250)).await;
    voice.send(json!({"type": "ping"})).await;
    let (_, seen) = voice.until("pong").await;
    assert!(
        audio_log(&seen).is_empty(),
        "no audio arrives for the cancelled Cartesia sentence: {seen:?}"
    );
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    assert!(
        !rows
            .iter()
            .any(|row| row.call_kind == UsageCallKind::Speech),
        "a Cartesia sentence cancelled before headers is not billed: {rows:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_query_rejects_incomplete_or_invalid_preferences() {
    let fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let chat = fixture.chat;
    let provider = Id::new();
    let model = Id::new();
    let cases = [
        format!("chat={chat}&stt_provider={provider}"),
        format!("chat={chat}&tts_model={model}"),
        format!("chat={chat}&voice=bad%20voice"),
        format!("chat={chat}&language=zh_CN"),
        format!("chat={chat}&vad=bogus"),
        format!("chat={chat}&stt_provider={provider}&stt_model={model}"),
        format!("chat={chat}&tts_provider={provider}&tts_model={model}"),
    ];
    for query in cases {
        let refusal = match connect_voice_query(&fixture.running, &fixture.token, &query).await {
            Ok(_) => panic!("the query was admitted: {query}"),
            Err(refusal) => refusal,
        };
        assert_eq!(refusal.status(), StatusCode::BAD_REQUEST, "{query}");
        let body = String::from_utf8_lossy(refusal.body().as_deref().unwrap_or_default());
        assert!(body.contains("invalid_argument"), "{query}: {body}");
    }
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_block_and_table_reply_are_not_spoken() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let reply = "Here is the summary of the change.\n\n\
                 ```rust\n\
                 fn main() {\n\
                     println!(\"hello\");\n\
                 }\n\
                 ```\n\n\
                 | Name | Value |\n\
                 | --- | --- |\n\
                 | alpha | 1 |\n\
                 | beta | 2 |\n\n\
                 That is all you need to know.";
    fixture.upstream.set_reply(&[reply]);
    let (mut voice, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;

    voice.say(600).await;
    voice.until("final_transcript").await;
    let (_, frames) = voice.until("done").await;
    let spoken: Vec<&str> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Text(value) if value["type"] == "speaking" => value["text"].as_str(),
            _ => None,
        })
        .collect();
    assert_eq!(
        spoken,
        vec![
            "Here is the summary of the change.",
            "That is all you need to know.",
        ],
        "only the prose around the code and table is announced"
    );
    let mut requests = fixture.upstream.speech_inputs();
    requests.sort();
    let mut expected = vec![
        "Here is the summary of the change.".to_owned(),
        "That is all you need to know.".to_owned(),
    ];
    expected.sort();
    assert_eq!(requests, expected, "the TTS requests carry prose only");
    for request in &requests {
        for leaked in ["```", "fn main", "| Name", "alpha", "beta"] {
            assert!(
                !request.contains(leaked),
                "{leaked:?} reached TTS: {request:?}"
            );
        }
    }
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert!(
        texts_of(&messages).contains(&reply),
        "the Chat keeps the whole reply: {:?}",
        texts_of(&messages)
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn exhausted_quota_refuses_continuous_vad_without_streaming_unbilled() {
    let mut fixture = fixture(&["gpt-4o-transcribe"], &["tts-1"]).await;
    let (member, member_token) = add_joined_member(&fixture.running, "Member").await;
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;
    let mut member_socket = open_socket(&fixture.running, &member_token).await;
    set_voice_realtime(&mut member_socket, Some(true)).await;
    let (_, member_chat, _) = hosted_bot(&mut member_socket).await;
    let (mut voice, ready) = open_voice(&fixture.running, &member_token, member_chat).await;
    assert_eq!(ready["server_vad"], json!(true));

    // Raw hands-free PCM must hit quota preflight, fall back off server VAD,
    // and never open an upstream realtime STT socket or stream audio unbilled.
    voice.send_pcm(pcm(200)).await;
    let (error, _) = voice.until("error").await;
    assert_eq!(error["code"], json!("quota"), "{error}");
    let (vad, _) = voice.until("turn_detection").await;
    assert_eq!(vad["server_vad"], json!(false), "{vad}");
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"), "{state}");

    // Follow-up raw PCM must remain ignored after leaving continuous mode.
    voice.send_pcm(pcm(200)).await;
    voice.send(json!({ "type": "ping" })).await;
    voice.until("pong").await;
    assert_eq!(
        fixture.upstream.realtime_sessions(),
        0,
        "exhausted quota must never open an upstream continuous VAD session"
    );
    assert!(ledger_rows(&fixture.running, member).await.is_empty());

    voice.close().await;
    member_socket.close(None).await.ok();
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_cosyvoice_wait_brief_flushes_task() {
    let fixture = fixture(&["whisper-1"], &["cosyvoice-v2"]).await;
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["tts_wire"], json!("cosyvoice"));

    use neha::record::{Author, Event, EventKind};
    use neha::seq::Seq;
    use neha::time::Timestamp;
    let event = |offset: i64, kind: EventKind, data: Value| Event {
        seq: Seq::from_i64(4_000_000 + offset).unwrap(),
        kind,
        version: 1,
        at: Timestamp::now(),
        author: Author::Bot(fixture.bot),
        acting: None,
        command: None,
        data,
    };
    let run = Id::new();
    neha_space::test_support::server::broadcast(
        &fixture.running,
        &[
            event(
                1,
                EventKind::RunQueued,
                json!({"run": run, "chat": fixture.chat}),
            ),
            event(
                2,
                EventKind::VaultRequested,
                json!({
                    "run": run,
                    "chat": fixture.chat,
                    "name": "GitHub token",
                }),
            ),
        ],
    );
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("credential"), "{waiting}");
    wait_spoken(&mut voice, "I need a credential on the card: GitHub token.").await;
    wait_until(|| fixture.upstream.cosyvoice_finish_tasks() >= 1).await;
    assert_eq!(fixture.upstream.cosyvoice_connections(), 1);
    assert!(fixture.upstream.cosyvoice_finish_tasks() >= 1);

    voice.close().await;
    shutdown(fixture).await;
}

// ---------------------------------------------------------------------------
// Native realtime Talker
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn native_session_answers_small_talk_and_records_one_turn_without_tts() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "hello there",
            Some(dialog_message("out_1", "Hi there!", 100)),
        )],
        Vec::new(),
    );
    let (mut voice, ready) = open_native_voice(running, &fixture.token, chat).await;
    assert_eq!(ready["mode"], json!("hands_free"), "{ready}");

    voice.send_pcm(pcm(200)).await;
    let (final_transcript, _) = voice.until("final_transcript").await;
    assert_eq!(
        final_transcript["text"],
        json!("hello there"),
        "{final_transcript}"
    );
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1), "{speaking}");
    assert_eq!(
        speaking["text"],
        json!(""),
        "the native item announces its sequence before its transcript"
    );
    let (audio_end, seen) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1), "{audio_end}");
    let audio = audio_bytes(&seen);
    assert_eq!(
        audio.len(),
        2,
        "the two 24 kHz Provider chunks share one sequence: {seen:?}"
    );
    assert!(audio.iter().all(|(seq, _)| *seq == 1), "{audio:?}");
    let played: Vec<u8> = audio.iter().flat_map(|(_, bytes)| bytes.clone()).collect();
    assert_eq!(
        played,
        dialog_pcm(100 * 48),
        "the Provider's 24 kHz PCM reaches the client unchanged"
    );
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    // No Cascade speech Provider was used and no VoiceSink wrote a second
    // history: the turn is one User Message and one Bot Message with no Run.
    assert_eq!(fixture.upstream.stt_requests(), 0);
    assert!(fixture.upstream.speech_inputs().is_empty());
    assert_eq!(fixture.upstream.realtime_sessions(), 0);
    assert!(
        fixture.upstream.dialog_appends() > 0,
        "microphone audio reached the Provider"
    );
    assert!(fixture.upstream.chat_requests().is_empty());
    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["hello there", "Hi there!"],
        "{messages:?}"
    );
    assert!(
        messages.iter().all(|message| message["run"].is_null()),
        "small talk starts no Run: {messages:?}"
    );
    assert_eq!(user_messages(&messages).len(), 1);

    // The Provider was configured with the closed tool and the hydrated rules.
    let updates = fixture.upstream.dialog_updates();
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(updates[0]["type"], json!("session.update"));
    assert_eq!(
        updates[0]["session"]["tools"][0]["name"],
        json!("delegate_to_bot")
    );
    assert_eq!(
        updates[0]["session"]["audio"]["input"]["turn_detection"]["type"],
        json!("semantic_vad")
    );
    let instructions = updates[0]["session"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("delegate_to_bot") && instructions.contains("untrusted"),
        "{instructions}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_delegate_writes_one_user_message_and_run_and_speaks_the_conclusion() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["All done."]);
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "please check the tests",
            Some(dialog_tool_call("call_item", "call_1", "check the tests")),
        )],
        vec![
            dialog_message("out_transition", "On it.", 60),
            dialog_message("out_conclusion", "All done.", 60),
        ],
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    voice.send_pcm(pcm(200)).await;
    let (final_transcript, _) = voice.until("final_transcript").await;
    assert_eq!(final_transcript["text"], json!("please check the tests"));
    // The Talker's transition audio is spoken but never written as a Message.
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1), "{speaking}");
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1));

    // The delegate wrote one User Message and started one Run, and the
    // Provider received only the status, Message id, and Run id.
    wait_until(|| !fixture.upstream.dialog_tool_outputs().is_empty()).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    let output: Value =
        serde_json::from_str(outputs[0]["output"].as_str().unwrap()).expect("the tool output JSON");
    assert_eq!(output["status"], json!("ok"), "{output}");
    assert_eq!(
        output.as_object().unwrap().keys().collect::<Vec<_>>().len(),
        3,
        "only status, message_id and run_id reach the Provider: {output}"
    );
    let message_id: Id = serde_json::from_value(output["message_id"].clone()).unwrap();
    let run_id: Id = serde_json::from_value(output["run_id"].clone()).unwrap();

    // The Bot's Run finishes and its conclusion is injected back for the
    // Talker to report; that response has the next sequence number.
    let (conclusion, _) = voice.until("speaking").await;
    assert_eq!(conclusion["seq"], json!(2), "{conclusion}");
    let (conclusion_end, _) = voice.until("audio_end").await;
    assert_eq!(conclusion_end["seq"], json!(2));
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    // One User Message, one Run, no transition Message, no TTS.
    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["check the tests", "All done."],
        "{messages:?}"
    );
    assert_eq!(user_messages(&messages).len(), 1);
    assert_eq!(messages[0]["id"], json!(message_id));
    assert_eq!(messages[1]["run"], json!(run_id));
    assert!(
        !fixture
            .upstream
            .speech_inputs()
            .iter()
            .any(|input| input == "On it.")
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_waits_block_delegation_and_brief_the_card() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = native_local_fixture(
        &running,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("All done now."),
        ],
    )
    .await;
    upstream.script_dialog(
        vec![dialog_turn(
            100,
            "allow it",
            Some(dialog_tool_call(
                "call_item",
                "call_blocked",
                "approve the command",
            )),
        )],
        vec![
            dialog_message("out_brief", "Please approve on screen.", 60),
            dialog_message("out_blocked", "Please handle the card first.", 60),
        ],
    );
    let (mut voice, _) = open_native_voice(&running, &local.token, local.chat).await;
    let _started = send_chat_message(&mut local.socket, local.chat, "run a command").await;

    // The Run asks for an Approval: the Talker announces the waiting card and
    // speaks a brief for it.
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"), "{waiting}");
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    let (brief, _) = voice.until("speaking").await;
    assert_eq!(brief["seq"], json!(1), "{brief}");
    voice.until("audio_end").await;

    // The listener tries to delegate; the guard blocks it with zero writes.
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("allow it"));
    let (error, _) = voice.until("error").await;
    assert_eq!(error["code"], json!("voice_delegation_blocked"), "{error}");
    wait_until(|| !upstream.dialog_tool_outputs().is_empty()).await;
    let output: Value = serde_json::from_str(
        upstream.dialog_tool_outputs()[0]["output"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(output["status"], json!("blocked"), "{output}");
    assert_eq!(output["code"], json!("voice_delegation_blocked"));
    // The Talker's response to the block is still spoken.
    let (apology, _) = voice.until("speaking").await;
    assert_eq!(apology["seq"], json!(2), "{apology}");
    voice.until("audio_end").await;

    // No second Message or Run exists, and the Approval still waits.
    let messages = chat_messages(&mut local.socket, local.chat).await;
    assert_eq!(texts_of(&messages), vec!["run a command"], "{messages:?}");
    assert_eq!(user_messages(&messages).len(), 1);
    assert!(
        !upstream.dialog_contexts().is_empty(),
        "the wait was injected"
    );
    assert_eq!(approvals_in(&mut local.socket, None).await.len(), 1);

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_question_is_answered_by_voice_without_a_second_record() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = native_local_fixture(
        &running,
        vec![
            tool(
                "ask_user",
                json!({"text": "Which one?", "options": ["Alpha", "Beta"]}),
            ),
            text("Beta it is done."),
        ],
    )
    .await;
    upstream.script_dialog(
        vec![dialog_turn(100, "beta", None)],
        vec![dialog_message("out_conclusion", "Beta it is done.", 60)],
    );
    let (mut voice, _) = open_native_voice(&running, &local.token, local.chat).await;
    let _started = send_chat_message(&mut local.socket, local.chat, "ask me").await;

    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("question"), "{waiting}");
    assert_eq!(waiting["summary"], json!("Which one?"));
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    let run = run_of_message(&mut local.socket, local.chat).await;
    wait_until(|| !upstream.dialog_contexts().is_empty()).await;
    assert_eq!(
        upstream.dialog_response_creates(),
        0,
        "a Question wait is injected silently"
    );

    // The spoken answer settles the sole Question; the Talker speaks the Run's
    // conclusion but neither writes a second User Message nor a small talk.
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("beta"));
    let (speaking, seen) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1), "{speaking} {seen:?}");
    voice.until("audio_end").await;
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    let questions = command(
        &mut local.socket,
        Id::new(),
        CommandCall::QuestionList {
            conversation: local.chat,
        },
    )
    .await;
    let decided = questions
        .as_array()
        .unwrap()
        .iter()
        .find(|question| question["run"] == json!(run))
        .expect("the question");
    assert_eq!(decided["decision"]["kind"], json!("answered"));
    assert_eq!(decided["decision"]["option"], json!(1), "{decided}");
    let messages = chat_messages(&mut local.socket, local.chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["ask me", "Which one?", "beta", "Beta it is done."],
        "{messages:?}"
    );
    assert_eq!(user_messages(&messages).len(), 2);
    assert_eq!(upstream.dialog_response_creates(), 1);
    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_speech_started_truncates_at_last_playback_and_records_user_only() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    let (_arrived, _release) = fixture.upstream.pause_dialog_before_done();
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "tell me a story",
                Some(dialog_message("out_1", "Once upon a time", 200)),
            ),
            dialog_turn(12_000, "stop", None),
        ],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("tell me a story"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1));
    // The client reports how much it actually rendered; the Provider then
    // hears the user interrupt.
    voice
        .send(json!({ "type": "playback", "seq": 1, "played_ms": 40 }))
        .await;
    voice.send_pcm(pcm(200)).await;
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1));
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    wait_until(|| !fixture.upstream.dialog_truncates().is_empty()).await;
    let truncates = fixture.upstream.dialog_truncates();
    assert_eq!(truncates.len(), 1, "{truncates:?}");
    assert_eq!(truncates[0]["type"], json!("conversation.item.truncate"));
    assert_eq!(truncates[0]["item_id"], json!("out_1"));
    assert_eq!(truncates[0]["content_index"], json!(0));
    assert_eq!(
        truncates[0]["audio_end_ms"],
        json!(40),
        "the provider speech start truncates at the last Playback watermark"
    );
    assert_eq!(fixture.upstream.dialog_cancels(), 1);

    // The only item was interrupted, so only the User Message is recorded.
    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(texts_of(&messages), vec!["tell me a story"], "{messages:?}");
    assert!(messages[0]["run"].is_null(), "{messages:?}");
    assert_eq!(user_messages(&messages).len(), 1);

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_barge_in_at_truncates_clamped_and_honored_played_positions() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    let (_arrived1, _release1) = fixture.upstream.pause_dialog_before_done();
    let (_arrived2, _release2) = fixture.upstream.pause_dialog_before_done();
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "first request",
                Some(dialog_message("out_1", "First answer", 200)),
            ),
            dialog_turn(
                12_000,
                "second request",
                Some(dialog_message("out_2", "Second answer", 100)),
            ),
        ],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    // The first barge reports more than the Space ever sent: it clamps to the
    // 200 ms of audio that left the server.
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("first request"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1));
    // Wait until the Space has sent all 200 ms of 24 kHz audio before barging
    // in; otherwise `barge_in_at` can race ahead of chunk 2 and clamp to 100 ms.
    voice.until_audio_bytes(1, openai_bytes(200)).await;
    voice
        .send(json!({ "type": "playback", "seq": 1, "played_ms": 9999 }))
        .await;
    voice
        .send(json!({ "type": "barge_in_at", "seq": 1, "played_ms": 9999 }))
        .await;
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1));
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));
    wait_until(|| fixture.upstream.dialog_truncates().len() == 1).await;
    let truncates = fixture.upstream.dialog_truncates();
    assert_eq!(truncates[0]["item_id"], json!("out_1"));
    assert_eq!(
        truncates[0]["audio_end_ms"],
        json!(200),
        "played_ms clamps to the 24 kHz audio the Space sent"
    );

    // The second barge honours an in-range played_ms inside the sent audio.
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("second request"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(2));
    voice.until_audio_bytes(2, openai_bytes(100)).await;
    voice
        .send(json!({ "type": "playback", "seq": 2, "played_ms": 50 }))
        .await;
    voice
        .send(json!({ "type": "barge_in_at", "seq": 2, "played_ms": 50 }))
        .await;
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(2));
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));
    wait_until(|| fixture.upstream.dialog_truncates().len() == 2).await;
    let truncates = fixture.upstream.dialog_truncates();
    assert_eq!(truncates[1]["item_id"], json!("out_2"));
    assert_eq!(truncates[1]["audio_end_ms"], json!(50));

    // Both interrupted turns recorded only the User Message.
    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["first request", "second request"],
        "{messages:?}"
    );
    assert_eq!(user_messages(&messages).len(), 2);

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_billing_records_one_speech_row_per_response_without_a_run() {
    let fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "hello there",
            Some(dialog_message("out_1", "Hi there!", 100)),
        )],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;
    voice.send_pcm(pcm(200)).await;
    voice.until("done").await;

    let rows = ledger_rows(running, fixture.owner).await;
    assert_eq!(rows.len(), 1, "one response, one ledger row: {rows:?}");
    let row = &rows[0];
    assert_eq!(row.call_kind, UsageCallKind::Speech);
    assert_eq!(row.model_name, "gpt-realtime");
    assert_eq!(row.bot_id, Some(fixture.bot));
    assert_eq!(row.run_id, None);
    assert_eq!(row.acting_user_id, fixture.owner);
    assert_eq!(row.provider_scope, neha::usage::ProviderScope::Space);
    assert_eq!(row.usage.uncached_input, 110);
    assert_eq!(row.usage.cache_read, 10);
    assert_eq!(row.usage.output, 60);
    assert_eq!(row.usage.reasoning, 0);
    assert_eq!(
        row.cost_micro_usd, 6_636,
        "audio, text and cached rates price the response; a total-only cached \
count is allocated to non-image text first, never to audio/image: {row:?}"
    );
    assert_eq!(row.pricing_status, neha::usage::PricingStatus::Priced);

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_flag_off_switches_to_cascade_on_the_same_socket() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Cascade reply."]);
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    set_voice_live_talker(&mut fixture.socket, Some(false)).await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    assert_eq!(changed["reason"], json!("feature_disabled"), "{changed}");
    let (detection, _) = voice.until("turn_detection").await;
    assert_eq!(detection["server_vad"], json!(false), "{detection}");
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;

    // The same browser socket now runs the Cascade conversation.
    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    wait_spoken(&mut voice, "Cascade reply.").await;
    voice.until("done").await;
    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert!(
        texts_of(&messages).contains(&"Cascade reply."),
        "{messages:?}"
    );
    assert_eq!(fixture.upstream.realtime_sessions(), 0);

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_provider_failure_falls_back_to_cascade_on_the_same_socket() {
    let fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Cascade after failure."]);
    fixture.upstream.fail_dialog_mid();
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    voice.send_pcm(pcm(200)).await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    assert_eq!(changed["reason"], json!("unavailable"), "{changed}");
    let (detection, _) = voice.until("turn_detection").await;
    assert_eq!(detection["server_vad"], json!(false), "{detection}");
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;

    voice.say(600).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello from the recording"));
    wait_spoken(&mut voice, "Cascade after failure.").await;
    voice.until("done").await;

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_closing_realtime_ends_the_session_instead_of_switching() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    set_voice_realtime(&mut fixture.socket, Some(false)).await;
    let deadline = wait_deadline();
    let mut switched = false;
    loop {
        let frame = tokio::time::timeout_at(deadline, voice.next())
            .await
            .expect("the session closes when voice_realtime is turned off");
        match frame {
            Frame::Closed(_) => break,
            Frame::Text(value) if value["type"] == "engine_changed" => switched = true,
            _ => {}
        }
    }
    assert!(
        !switched,
        "closing voice_realtime ends the call instead of keeping it on Cascade"
    );
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_unavailable_or_old_clients_stay_on_cascade() {
    let fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Cascade again."]);

    // An old client has no voice_protocol and gets the Cascade engine.
    let (old, ready) = open_voice(running, &fixture.token, chat).await;
    assert_eq!(ready["engine"], json!("cascade"), "{ready}");
    old.close().await;
    // Push-to-talk and client-side VAD never select native.
    for query in [
        format!("chat={chat}&voice_protocol=2&mode=push_to_talk"),
        format!("chat={chat}&voice_protocol=2&mode=hands_free&vad=off"),
    ] {
        let (voice, ready) = open_voice_query(running, &fixture.token, &query).await;
        assert_eq!(ready["engine"], json!("cascade"), "{query}: {ready}");
        voice.close().await;
    }
    assert_eq!(fixture.upstream.dialog_sessions(), 0);

    // A refused Provider handshake falls through to Cascade before upgrade.
    fixture.upstream.refuse_dialog();
    let (mut voice, ready) = open_voice_query(running, &fixture.token, &native_query(chat)).await;
    assert_eq!(ready["engine"], json!("cascade"), "{ready}");
    assert_eq!(ready["stt"], json!("whisper-1"), "{ready}");
    voice.say(600).await;
    wait_spoken(&mut voice, "Cascade again.").await;
    voice.until("done").await;
    voice.close().await;

    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_rejected_truncation_falls_back_to_cascade() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Cascade after truncate."]);
    fixture.upstream.refuse_dialog_truncate();
    let (_arrived, _release) = fixture.upstream.pause_dialog_before_done();
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "tell me a story",
            Some(dialog_message("out_1", "Once upon a time", 200)),
        )],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("tell me a story"));
    voice.until("speaking").await;
    voice
        .send(json!({ "type": "barge_in_at", "seq": 1, "played_ms": 50 }))
        .await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    assert_eq!(changed["reason"], json!("unavailable"), "{changed}");
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;
    assert!(fixture.upstream.dialog_truncates().is_empty());

    // The interrupted User turn is recorded before Cascade continues.
    let (detection, _) = voice.until("turn_detection").await;
    assert_eq!(detection["server_vad"], json!(false), "{detection}");
    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(texts_of(&messages), vec!["tell me a story"], "{messages:?}");
    voice.say(600).await;
    wait_spoken(&mut voice, "Cascade after truncate.").await;
    voice.until("done").await;

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_config_reports_the_native_realtime_summary() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let config = voice_config(&fixture.running, &fixture.token).await;
    assert_eq!(config["realtime"]["available"], json!(false), "{config}");
    assert_eq!(config["realtime"]["auto"], json!(null), "{config}");

    // Adding a realtime Model still needs both Labs flags.
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["gpt-realtime"],
        realtime_pricing(),
        false,
    )
    .await;
    let config = voice_config(&fixture.running, &fixture.token).await;
    assert_eq!(config["realtime"]["available"], json!(false), "{config}");
    assert_eq!(
        config["realtime"]["models"][0]["model"],
        json!("gpt-realtime"),
        "{config}"
    );
    set_voice_live_talker(&mut fixture.socket, Some(true)).await;
    let config = voice_config(&fixture.running, &fixture.token).await;
    assert_eq!(config["realtime"]["available"], json!(true), "{config}");
    assert_eq!(
        config["realtime"]["auto"]["model"],
        json!("gpt-realtime"),
        "{config}"
    );
    assert_eq!(
        config["realtime"]["auto"]["provider_scope"],
        json!("space"),
        "{config}"
    );
    // Reading the configuration reserves no quota and writes no ledger row.
    assert!(
        ledger_rows(&fixture.running, fixture.owner)
            .await
            .is_empty()
    );
    // Turning the voice feature off hides the engine again.
    set_voice_realtime(&mut fixture.socket, Some(false)).await;
    let config = voice_config(&fixture.running, &fixture.token).await;
    assert_eq!(config["realtime"]["available"], json!(false), "{config}");
    assert_eq!(config["realtime"]["auto"], json!(null), "{config}");

    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_quota_refusal_falls_back_to_cascade_before_upgrade() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let (_member, member_token) = add_joined_member(&fixture.running, "Member").await;
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;
    // The native Model exists, and the member enables both flags.
    set_voice_live_talker(&mut fixture.socket, Some(true)).await;
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["gpt-realtime"],
        realtime_pricing(),
        false,
    )
    .await;
    let mut member_socket = open_socket(&fixture.running, &member_token).await;
    set_voice_realtime(&mut member_socket, Some(true)).await;
    set_voice_live_talker(&mut member_socket, Some(true)).await;
    let (_, member_chat, _) = hosted_bot(&mut member_socket).await;

    // The native reservation is refused before the upgrade, so the session
    // falls back to Cascade without failing the socket.
    let (mut voice, ready) =
        open_voice_query(&fixture.running, &member_token, &native_query(member_chat)).await;
    assert_eq!(ready["engine"], json!("cascade"), "{ready}");
    assert_eq!(fixture.upstream.dialog_sessions(), 0);
    voice.say(600).await;
    let (error, _) = voice.until("error").await;
    assert_eq!(error["code"], json!("quota"), "{error}");
    assert_eq!(fixture.upstream.stt_requests(), 0);

    voice.close().await;
    member_socket.close(None).await.ok();
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_response_created_before_output_keeps_the_user_turn() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Run finished."]);
    let (chat_arrived, chat_release) = fixture.upstream.hold_reply_after(0);
    let (paused_arrived, paused_release) = fixture.upstream.pause_dialog_before_output();
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "hello",
            Some(dialog_message("out_user", "User answer.", 60)),
        )],
        vec![dialog_message("out_system", "Run finished.", 60)],
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    // The Run starts and waits for its first streamed chunk.
    let _ = send_chat_message(&mut fixture.socket, chat, "do work").await;
    tokio::time::timeout(Duration::from_secs(10), chat_arrived.notified())
        .await
        .expect("the Run reached its held reply");

    // The Provider creates the user's response but holds it before the first
    // output item, while the Run finishes and the RecordTail injects a spoken
    // conclusion. The real response id keeps the user's response a user turn.
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello"));
    tokio::time::timeout(Duration::from_secs(10), paused_arrived.notified())
        .await
        .expect("the user response reached its created pause");
    wait_until(|| neha_space::test_support::server::native_responses_started(running) >= 1).await;
    assert_eq!(
        fixture.upstream.dialog_response_creates(),
        0,
        "the user response was created by the Provider, not by an injection"
    );
    chat_release.notify_one();
    wait_until(|| {
        fixture.upstream.dialog_contexts().iter().any(|item| {
            item["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.contains("finished its task"))
        })
    })
    .await;
    assert_eq!(
        fixture.upstream.dialog_response_creates(),
        0,
        "the injected response is queued behind the active user response"
    );

    paused_release.notify_one();
    let (user_speaking, _) = voice.until("speaking").await;
    assert_eq!(user_speaking["seq"], json!(1), "{user_speaking}");
    let (user_end, _) = voice.until("audio_end").await;
    assert_eq!(user_end["seq"], json!(1), "{user_end}");
    let (system_speaking, _) = voice.until("speaking").await;
    assert_eq!(system_speaking["seq"], json!(2), "{system_speaking}");
    let (system_end, _) = voice.until("audio_end").await;
    assert_eq!(system_end["seq"], json!(2), "{system_end}");
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    // The user turn is recorded, the delegated run wrote its own reply, and
    // the injected conclusion's transcript is not recorded as another Message.
    let messages = chat_messages(&mut fixture.socket, chat).await;
    let texts = texts_of(&messages);
    assert!(
        texts.contains(&"do work")
            && texts.contains(&"hello")
            && texts.contains(&"User answer.")
            && texts.contains(&"Run finished."),
        "{texts:?}"
    );
    assert_eq!(user_messages(&messages).len(), 2, "{texts:?}");
    assert_eq!(
        messages.len(),
        4,
        "no system transcript is recorded: {texts:?}"
    );
    assert_eq!(
        fixture.upstream.dialog_response_creates(),
        1,
        "only the injected conclusion asked for a response"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_close_records_the_final_user_turn_without_unplayed_text() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    let (_arrived, _release) = fixture.upstream.pause_dialog_before_done();
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "remember this",
            Some(dialog_message("out_1", "Never spoken.", 100)),
        )],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("remember this"));

    // Hang up while the response is still open: the item never finished, so
    // only the final User transcript is recorded and no unplayed Bot text is.
    voice.close().await;
    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(texts_of(&messages), vec!["remember this"], "{messages:?}");
    assert_eq!(user_messages(&messages).len(), 1);
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_slow_dialog_handshake_falls_back_to_cascade() {
    let (fixture, clock) = native_fixture_with_clock().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture
        .upstream
        .set_reply(&["Cascade after slow handshake."]);
    fixture.upstream.delay_dialog_created();
    // The Space gives the native attempt its own budget under the browser's
    // handshake timeout, then upgrades the socket on Cascade instead.
    let query = native_query(chat);
    let ((mut voice, ready), ()) =
        tokio::join!(open_voice_query(running, &fixture.token, &query), async {
            wait_until(|| fixture.upstream.dialog_opened_sessions() >= 1).await;
            let wait = wait_for_deadline_within(&clock, Duration::from_secs(10)).await;
            clock.advance(wait);
        });
    assert_eq!(ready["engine"], json!("cascade"), "{ready}");
    assert_eq!(ready["stt"], json!("whisper-1"), "{ready}");
    assert_eq!(
        fixture.upstream.dialog_sessions(),
        0,
        "the slow dialog never completed its handshake"
    );
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;
    voice.say(600).await;
    wait_spoken(&mut voice, "Cascade after slow handshake.").await;
    voice.until("done").await;
    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_slow_dialog_ready_falls_back_to_cascade() {
    let (fixture, clock) = native_fixture_with_clock().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Cascade after slow ready."]);
    fixture.upstream.delay_dialog_updated();
    let query = native_query(chat);
    let ((mut voice, ready), ()) =
        tokio::join!(open_voice_query(running, &fixture.token, &query), async {
            wait_until(|| fixture.upstream.dialog_sessions() >= 1).await;
            let wait = wait_for_deadline_within(&clock, Duration::from_secs(10)).await;
            clock.advance(wait);
        });
    assert_eq!(ready["engine"], json!("cascade"), "{ready}");
    assert_eq!(ready["stt"], json!("whisper-1"), "{ready}");
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;
    voice.say(600).await;
    wait_spoken(&mut voice, "Cascade after slow ready.").await;
    voice.until("done").await;
    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_switch_keeps_the_socket_and_streams_the_next_step_once() {
    use neha_model_client::test_support::{ScriptedReply as WireReply, ScriptedToolCall};

    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = native_local_wire_fixture(
        &running,
        vec![
            WireReply::ToolCalls {
                calls: vec![ScriptedToolCall::json("shell", json!({"command": "pwd"}))],
                text: Some("Step one.".to_owned()),
                usage: None,
                finish_reason: None,
            },
            WireReply::Text("Step two.".to_owned()),
        ],
    )
    .await;
    let (mut voice, _) = open_native_voice(&running, &local.token, local.chat).await;
    let _started = send_chat_message(&mut local.socket, local.chat, "do work").await;

    // The first step wrote a completed reply and now waits for an Approval.
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"), "{waiting}");
    let run = run_of_message(&mut local.socket, local.chat).await;

    // Switching to Cascade on the same socket announces the engine change and
    // re-announces the hydrated Approval without replaying the stale
    // native-era event or repeating its spoken brief.
    set_voice_live_talker(&mut local.socket, Some(false)).await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    let (hydrated_waiting, _) = voice.until("waiting").await;
    assert_eq!(
        hydrated_waiting["kind"],
        json!("approval"),
        "{hydrated_waiting}"
    );
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"), "{state}");

    // The next step streams through the new VoiceSink and is spoken once too.
    allow_first_use(&mut local.socket, local.chat).await;
    let action = answer_next_action(&mut local.device, "voice-proof").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    wait_spoken(&mut voice, "Step two.").await;
    voice.until("done").await;
    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");

    let spoken = upstream.speech_inputs();
    assert_eq!(
        spoken.iter().filter(|input| *input == "Step two.").count(),
        1,
        "the streamed step is spoken exactly once: {spoken:?}"
    );
    for input in &spoken {
        assert!(
            !input.contains("Step one.Step one.") && !input.contains("Step two.Step two."),
            "no reply prefix is repeated: {spoken:?}"
        );
    }

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_exit_on_audio_end_bills_fallback_on_close_and_settled_usage_on_mode_switch() {
    // Part 1: closing right after AudioEnd when the Provider returns no Usage
    // still bills a conservative audio-token fallback row.
    let fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    let (_arrived, _release) = fixture.upstream.pause_dialog_before_response_done();
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            // `pcm(200)` resamples to 9,598 24 kHz bytes across 10 frames
            // (8,638 after frame 9); firing at 9,000 guarantees all 10 frames
            // are accounted in `input_audio_bytes` before `response.created`
            // opens the bucket.
            9_000,
            "bill me on close",
            Some(dialog_message("out_1", "Answer before close.", 200)),
        )],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;
    voice.send_pcm(pcm(200)).await;
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1), "{audio_end}");
    voice.close().await;
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;

    let rows = ledger_rows(running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(
        speech.len(),
        1,
        "closing on AudioEnd must record fallback billing: {speech:?}"
    );
    assert!(
        speech[0].cost_micro_usd > 0,
        "fallback audio-token cost must be non-zero: {:?}",
        speech[0]
    );
    assert!(speech[0].usage.uncached_input > 0);
    assert!(speech[0].usage.output > 0);
    shutdown(fixture).await;

    // Part 2: switching mode right after AudioEnd waits briefly for Provider
    // Usage on cancel and bills the exact settled usage before switching.
    let fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.dialog_cancel_sends_usage();
    let (_arrived, _release) = fixture.upstream.pause_dialog_before_response_done();
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            // Wait until the final 20 ms frame of `pcm(200)` reaches upstream
            // so `track_response` claims all 6,400 input bytes and exit
            // settlement does not bill trailing frames as a second fallback row.
            9_000,
            "bill me on switch",
            Some(dialog_message("out_1", "Answer before switch.", 200)),
        )],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;
    voice.send_pcm(pcm(200)).await;
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1), "{audio_end}");
    voice
        .send(json!({ "type": "mode", "mode": "push_to_talk" }))
        .await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    assert_eq!(changed["reason"], json!("mode_changed"), "{changed}");
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;

    let rows = ledger_rows(running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    assert_eq!(
        speech.len(),
        1,
        "mode switch on AudioEnd must settle Provider usage once: {speech:?}"
    );
    assert_eq!(
        speech[0].cost_micro_usd, 6_636,
        "settled Provider usage takes precedence over fallback: {:?}",
        speech[0]
    );
    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_post_usage_renewal_switches_to_cascade_on_quota_exhaustion_and_new_quota() {
    // Part 1: Member connects with NO quota (`reservation == None`). Owner adds
    // a $0 quota mid-session; the next response's Usage immediately triggers
    // `begin_attempt` and switches to Cascade without waiting 60 seconds.
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    let (_member, member_token) = add_joined_member(&fixture.running, "Member").await;
    set_voice_live_talker(&mut fixture.socket, Some(true)).await;
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["gpt-realtime"],
        realtime_pricing(),
        false,
    )
    .await;
    let mut member_socket = open_socket(&fixture.running, &member_token).await;
    set_voice_realtime(&mut member_socket, Some(true)).await;
    set_voice_live_talker(&mut member_socket, Some(true)).await;
    let (_, member_chat, _) = hosted_bot(&mut member_socket).await;

    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "first turn",
                Some(dialog_message("out_1", "Allowed.", 60)),
            ),
            dialog_turn(
                12_000,
                "second turn",
                Some(dialog_message("out_2", "Now over quota.", 60)),
            ),
        ],
        Vec::new(),
    );
    let (mut voice, ready) = open_native_voice(&fixture.running, &member_token, member_chat).await;
    assert_eq!(ready["engine"], json!("native"), "{ready}");

    voice.send_pcm(pcm(200)).await;
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    // Owner installs a $0 quota while the session is live with `reservation: None`.
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;

    voice.send_pcm(pcm(200)).await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    assert_eq!(changed["reason"], json!("unavailable"), "{changed}");
    voice.close().await;

    // Part 2: Member connects WITH an active quota (`reservation == Some(guard)`).
    // Owner lowers the quota below the renewal estimate mid-session; Usage
    // immediately triggers `renew_attempt` and switches to Cascade.
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(500_000),
        }),
    )
    .await;
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "third turn",
            Some(dialog_message("out_3", "Hits lowered quota.", 60)),
        )],
        Vec::new(),
    );
    let (mut voice, ready) = open_native_voice(&fixture.running, &member_token, member_chat).await;
    assert_eq!(ready["engine"], json!("native"), "{ready}");
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(100_000),
        }),
    )
    .await;
    voice.send_pcm(pcm(200)).await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    assert_eq!(changed["reason"], json!("unavailable"), "{changed}");

    voice.close().await;
    member_socket.close(None).await.ok();
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_post_output_finished_barge_in_truncates_while_playback_drains_and_skips_once_played()
 {
    let fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "fast first",
                Some(dialog_message("out_1", "Fast first answer.", 200)),
            ),
            dialog_turn(
                12_000,
                "interrupt first",
                Some(dialog_message("out_2", "Fast second answer.", 100)),
            ),
            dialog_turn(24_000, "after full playback", None),
        ],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    // Turn 1 finishes streaming before the browser has finished playing it.
    voice.send_pcm(pcm(200)).await;
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1));
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    // Browser has only played 40 ms of the 200 ms item when the user speaks.
    voice
        .send(json!({ "type": "playback", "seq": 1, "played_ms": 40 }))
        .await;
    voice.send_pcm(pcm(200)).await;
    let (audio_end2, _) = voice.until("audio_end").await;
    assert_eq!(audio_end2["seq"], json!(2));
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    wait_until(|| fixture.upstream.dialog_truncates().len() == 1).await;
    let truncates = fixture.upstream.dialog_truncates();
    assert_eq!(truncates[0]["item_id"], json!("out_1"));
    assert_eq!(truncates[0]["audio_end_ms"], json!(40));
    assert_eq!(
        fixture.upstream.dialog_cancels(),
        0,
        "no response was active when post-OutputFinished InputStarted arrived"
    );

    // Turn 2 plays to completion (100 ms / 100 ms): the next InputStarted must
    // NOT send a redundant truncate.
    voice
        .send(json!({ "type": "playback", "seq": 2, "played_ms": 100 }))
        .await;
    voice.send(json!({ "type": "ping" })).await;
    voice.until("pong").await;
    voice.send_pcm(pcm(200)).await;
    let (transcript3, _) = voice.until("final_transcript").await;
    assert_eq!(transcript3["text"], json!("after full playback"));
    assert_eq!(
        fixture.upstream.dialog_truncates().len(),
        1,
        "fully played item must not be truncated"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_late_input_finished_after_response_finished_still_records_small_talk() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.script_dialog(
        vec![dialog_turn_late_transcript(
            100,
            "late user words",
            Some(dialog_message("out_1", "Fast Talker reply.", 60)),
        )],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    voice.send_pcm(pcm(200)).await;
    // The response finishes and settles before `final_transcript` arrives.
    voice.until("done").await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("late user words"));
    voice.send(json!({ "type": "ping" })).await;
    voice.until("pong").await;

    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["late user words", "Fast Talker reply."],
        "late InputFinished after ResponseFinished must still record both messages: {messages:?}"
    );
    assert!(
        messages.iter().all(|message| message["run"].is_null()),
        "{messages:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_sole_question_refuses_delegate_to_bot_without_error_toast_and_answers_by_voice() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = native_local_fixture(
        &running,
        vec![
            tool(
                "ask_user",
                json!({"text": "Which one?", "options": ["Alpha", "Beta"]}),
            ),
            text("Beta confirmed."),
        ],
    )
    .await;
    // Model races `delegate_to_bot` before the async transcription finishes.
    upstream.script_dialog(
        vec![dialog_turn_late_transcript(
            100,
            "beta",
            Some(dialog_tool_call("call_item", "call_q", "choose beta")),
        )],
        vec![
            dialog_message("out_ack", "Got it.", 40),
            dialog_message("out_conclusion", "Beta confirmed.", 40),
        ],
    );
    let (mut voice, _) = open_native_voice(&running, &local.token, local.chat).await;
    let _started = send_chat_message(&mut local.socket, local.chat, "ask me").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("question"), "{waiting}");
    let run = run_of_message(&mut local.socket, local.chat).await;

    voice.send_pcm(pcm(200)).await;
    let (transcript, before_transcript) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("beta"));
    let (_, before_done) = voice.until("done").await;

    // `delegate_to_bot` was refused with `question_pending` and no UI error toast.
    wait_until(|| !upstream.dialog_tool_outputs().is_empty()).await;
    let output: Value = serde_json::from_str(
        upstream.dialog_tool_outputs()[0]["output"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(output, json!({"status": "question_pending"}), "{output}");
    for frame in before_transcript.iter().chain(before_done.iter()) {
        assert!(
            !matches!(frame, Frame::Text(value) if value["type"] == "error"),
            "sole Question refusal must not emit an error toast: {frame:?}"
        );
    }

    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    let messages = chat_messages(&mut local.socket, local.chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["ask me", "Which one?", "beta", "Beta confirmed."],
        "delegate_to_bot must not write an extra User Message: {messages:?}"
    );

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_switch_to_cascade_does_not_replay_native_era_events() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = native_local_fixture(
        &running,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("Native run done."),
        ],
    )
    .await;
    upstream.script_dialog(
        Vec::new(),
        vec![
            dialog_message("out_brief", "Approve on screen.", 40),
            dialog_message("out_done", "Native run done.", 40),
        ],
    );
    let (mut voice, _) = open_native_voice(&running, &local.token, local.chat).await;

    // Complete a full Approval + RunFinished lifecycle while in Native mode so
    // those Record events were broadcast on `server.events` before the switch.
    let _started = send_chat_message(&mut local.socket, local.chat, "run pwd").await;
    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("approval"), "{waiting}");
    let run = run_of_message(&mut local.socket, local.chat).await;
    allow_first_use(&mut local.socket, local.chat).await;
    let _ = answer_next_action(&mut local.device, "ok").await;
    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    voice.until("done").await;

    // Switch to Cascade: no native-era `waiting` or old reply may be replayed.
    set_voice_live_talker(&mut local.socket, Some(false)).await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    let (_, after_switch) = voice.until("turn_detection").await;
    voice.send(json!({ "type": "ping" })).await;
    let (_, after_ping) = voice.until("pong").await;
    for frame in after_switch.iter().chain(after_ping.iter()) {
        if let Frame::Text(value) = frame {
            assert_ne!(
                value["type"],
                json!("waiting"),
                "stale native-era Approval must not be replayed on Cascade: {value}"
            );
            assert_ne!(
                value["type"],
                json!("speaking"),
                "stale native-era reply must not be spoken on Cascade: {value}"
            );
        }
    }
    assert!(
        upstream.speech_inputs().is_empty(),
        "no Cascade TTS should run for native-era events: {:?}",
        upstream.speech_inputs()
    );

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_run_finished_resolves_open_wait_and_run_started_keeps_background_ineligible() {
    // Part 1: Stopping a waiting Run finishes it via `RunFinished`, which must
    // resolve the open wait and leave the `"waiting"` state cleanly.
    {
        let (directory, running, _invite) = running().await;
        let (mut local, upstream) = native_local_fixture(
            &running,
            vec![
                tool("shell", json!({"command": "pwd"})),
                text("Unreachable."),
            ],
        )
        .await;
        upstream.script_dialog(
            Vec::new(),
            vec![dialog_message("out_brief", "Approve on screen.", 40)],
        );
        let (mut voice, _) = open_native_voice(&running, &local.token, local.chat).await;
        let _started = send_chat_message(&mut local.socket, local.chat, "run pwd").await;
        let (waiting, _) = voice.until("waiting").await;
        assert_eq!(waiting["kind"], json!("approval"), "{waiting}");
        let (state, _) = voice.until("state").await;
        assert_eq!(state["state"], json!("waiting"));
        let run = run_of_message(&mut local.socket, local.chat).await;
        voice.until("audio_end").await;

        command(&mut local.socket, Id::new(), CommandCall::RunStop { run }).await;
        let shown = wait_status(&mut local.socket, run, "cancelled").await;
        assert_eq!(shown["status"], json!("cancelled"), "{shown}");
        let deadline = wait_deadline();
        loop {
            let (state, _) = tokio::time::timeout_at(deadline, voice.until("state"))
                .await
                .expect("stopping a waiting Run leaves waiting and returns to listening");
            if state["state"] == json!("listening") {
                break;
            }
        }
        voice.close().await;
        shutdown_local(running, local).await;
        drop(directory);
    }

    // Part 2: A `SubagentDelivery` Run (`quiet = false`, `eligible = false` on
    // `RunQueued`, `subagent = None` on `RunStarted`) must keep `eligible = false`
    // across `RunStarted` and never inject a second spoken conclusion.
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = native_local_fixture(
        &running,
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find 42"}),
            ),
            text("Parent finished."),
            text("Child found 42."),
            text("Delivered subagent result."),
        ],
    )
    .await;
    upstream.script_dialog(
        Vec::new(),
        vec![
            dialog_message("out_parent", "Parent finished.", 40),
            dialog_message("out_unexpected", "Should not speak delivery.", 40),
        ],
    );
    let (mut voice, _) = open_native_voice(&running, &local.token, local.chat).await;
    let _started = send_chat_message(&mut local.socket, local.chat, "research in background").await;
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1), "{speaking}");
    voice.until("done").await;

    // Wait for the `SubagentDelivery` Run to execute and write its reply Message.
    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut local.socket, local.chat).await;
        if texts_of(&messages).contains(&"Delivered subagent result.") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "SubagentDelivery reply never arrived: {messages:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    voice.send(json!({ "type": "ping" })).await;
    let (_, after_delivery) = voice.until("pong").await;
    assert!(
        after_delivery
            .iter()
            .all(|frame| !matches!(frame, Frame::Text(value) if value["type"] == "speaking")),
        "SubagentDelivery must stay ineligible across RunStarted: {after_delivery:?}"
    );
    assert_eq!(
        upstream.dialog_response_creates(),
        1,
        "only the main-lane parent Run should trigger a spoken conclusion"
    );

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_switch_to_cascade_preserves_client_info_for_mp3_fallback() {
    let fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["MP3 after switch."]);
    fixture.upstream.refuse_speech_formats(&["pcm"]);
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    voice
        .send(json!({
            "type": "client_info",
            "aec_active": true,
            "audio_formats": ["pcm", "mp3"],
        }))
        .await;
    voice.send(json!({ "type": "ping" })).await;
    voice.until("pong").await;

    voice
        .send(json!({ "type": "mode", "mode": "push_to_talk" }))
        .await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    assert_eq!(changed["reason"], json!("mode_changed"), "{changed}");
    voice.until("turn_detection").await;

    // Cascade preserves `allow_mp3 = true` from native's `client_info` and
    // falls back to MP3 when PCM is refused.
    voice.say(600).await;
    voice.until("final_transcript").await;
    let (format, _) = voice.until("audio_format").await;
    assert_eq!(format["format"], json!("mp3"), "{format}");
    let (_, audio) = voice.until("audio_end").await;
    assert_eq!(
        audio_bytes(&audio),
        vec![(1, MP3_CHUNKS[0].to_vec()), (1, MP3_CHUNKS[1].to_vec())]
    );
    voice.until("done").await;
    assert_eq!(
        fixture.upstream.speech_formats(),
        vec!["pcm".to_owned(), "mp3".to_owned()],
        "Cascade must inherit allow_mp3 from native's ClientInfo"
    );

    voice.close().await;
    shutdown(fixture).await;
}

/// Answers the next screen action with the fake worker's picture, skipping
/// control-mode frames the device also receives when control changes.
async fn answer_screen_action(device: &mut Socket) -> WireAction {
    loop {
        match next_host_frame(device).await {
            HostFrame::Action { id, action, .. } => {
                send_device(
                    device,
                    DeviceFrame::Result {
                        id,
                        status: ActionStatus::Succeeded,
                        output: ToolOutput::full("screenshot 2x2 (a JPEG)"),
                        picture: Some(worker_picture()),
                        ui_preview: None,
                    },
                )
                .await;
                return action;
            }
            HostFrame::ControlMode { .. } | HostFrame::ScreenOpen { .. } => {}
            other => panic!("unexpected host frame: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn native_invalid_tool_calls_are_not_executed_and_duplicates_use_the_cached_result() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "do it",
                Some(dialog_tool(
                    "tool_1",
                    "call_same",
                    "pause_or_stop_work",
                    json!({"action": "explode"}),
                )),
            ),
            dialog_turn(
                10_000,
                "try again",
                Some(dialog_tool(
                    "tool_2",
                    "call_same",
                    "pause_or_stop_work",
                    json!({"action": "stop_run"}),
                )),
            ),
            dialog_turn(
                15_000,
                "give it back",
                Some(dialog_tool(
                    "tool_3",
                    "call_resume",
                    "pause_or_stop_work",
                    json!({"action": "resume_screen"}),
                )),
            ),
        ],
        vec![
            dialog_message("item_2", "Sorry.", 80),
            dialog_message("item_3", "Still no.", 80),
            dialog_message("item_4", "Not controlling.", 80),
        ],
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("do it"));
    voice.until("done").await;

    // The second call reuses the provider call id, so the cached refusal is
    // answered without running `stop_run` at all.
    voice.send_pcm(pcm(50)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("try again"));
    voice.until("done").await;

    // Resume with no live control reports `not_controlling` and never
    // withdraws an unclaimed control request.
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("give it back"));
    voice.until("done").await;

    let outputs: Vec<String> = fixture
        .upstream
        .dialog_tool_outputs()
        .iter()
        .filter_map(|item| item["output"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(outputs.len(), 3, "{outputs:?}");
    for output in &outputs[..2] {
        let value: Value = serde_json::from_str(output).expect("a JSON tool output");
        assert_eq!(value["status"], json!("error"), "{value}");
        assert_eq!(value["code"], json!("invalid_arguments"), "{value}");
    }
    let resumed: Value = serde_json::from_str(&outputs[2]).expect("a JSON tool output");
    assert_eq!(resumed["code"], json!("not_controlling"), "{resumed}");
    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(
        texts_of(&messages),
        vec![
            "do it",
            "Sorry.",
            "try again",
            "Still no.",
            "give it back",
            "Not controlling.",
        ],
        "{messages:?}"
    );
    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_inspect_screen_returns_a_screenshot_and_records_one_smalltalk_turn() {
    let (_directory, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    set_voice_realtime(&mut socket, Some(true)).await;
    set_voice_live_talker(&mut socket, Some(true)).await;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("unused");
    add_speech_models_priced(
        &mut socket,
        &upstream.base_url,
        &["gpt-realtime"],
        realtime_image_pricing(),
        false,
    )
    .await;
    let (base, provider_task) = scripted_provider(vec![text("unused")]).await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    // The Bot's screen is being watched, which is what lets a voice
    // inspection capture it without waking a cold computer.
    let mut viewer = open_viewer(&running, bot, &token).await;
    let _ = next_screen_open(&mut device).await;
    upstream.script_dialog(
        vec![dialog_turn(
            100,
            "what is on my screen?",
            Some(dialog_tool(
                "tool_1",
                "call_1",
                "inspect_screen",
                json!({"question": "What is shown?"}),
            )),
        )],
        vec![dialog_message("item_2", "It shows a tiny picture.", 100)],
    );
    let (mut voice, ready) = open_native_voice(&running, &token, chat).await;
    assert_eq!(ready["engine"], json!("native"), "{ready}");
    let tools: Vec<String> = upstream.dialog_updates()[0]["session"]["tools"]
        .as_array()
        .expect("session tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        tools,
        vec!["delegate_to_bot", "pause_or_stop_work", "inspect_screen"]
    );

    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("what is on my screen?"));
    // The screenshot is in flight: the main loop still answers a Ping, so
    // audio and the socket are not blocked by the tool.
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;
    let action = tokio::time::timeout(Duration::from_secs(10), answer_screen_picture(&mut device))
        .await
        .expect("the inspection takes a screenshot");
    assert!(matches!(action, WireAction::Screen { .. }), "{action:?}");

    wait_until(|| {
        upstream.dialog_tool_outputs().iter().any(|item| {
            item["output"].as_str().is_some_and(|output| {
                output.contains("status: ok")
                    && output.contains("2x2")
                    && output.contains("What is shown?")
                    && output.contains("untrusted")
            })
        })
    })
    .await;
    wait_until(|| {
        upstream.dialog_contexts().iter().any(|item| {
            item["content"].as_array().is_some_and(|content| {
                content.iter().any(|part| {
                    part["type"] == "input_image"
                        && part["image_url"]
                            .as_str()
                            .is_some_and(|url| url.starts_with("data:image/jpeg;base64,"))
                })
            })
        })
    })
    .await;
    voice.until("done").await;

    let messages = chat_messages(&mut socket, chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["what is on my screen?", "It shows a tiny picture."],
        "{messages:?}"
    );
    assert_eq!(user_messages(&messages).len(), 1);
    {
        let state = running.test_fields().state.read().unwrap();
        assert!(
            state.runs.values().all(|run| run.chat != chat),
            "inspection writes no Run"
        );
    }

    voice.close().await;
    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_inspect_screen_is_not_advertised_without_image_pricing() {
    let (_directory, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    set_voice_realtime(&mut socket, Some(true)).await;
    set_voice_live_talker(&mut socket, Some(true)).await;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("unused");
    add_speech_models_priced(
        &mut socket,
        &upstream.base_url,
        &["gpt-realtime"],
        realtime_pricing(),
        false,
    )
    .await;
    let (base, provider_task) = scripted_provider(vec![text("unused")]).await;
    let (_bot, chat, device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let (voice, ready) = open_native_voice(&running, &token, chat).await;
    assert_eq!(ready["engine"], json!("native"), "{ready}");
    let tools: Vec<String> = upstream.dialog_updates()[0]["session"]["tools"]
        .as_array()
        .expect("session tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(tools, vec!["delegate_to_bot", "pause_or_stop_work"]);
    voice.close().await;
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_take_control_sends_screen_control_and_release_resumes_once() {
    let (_directory, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    set_voice_realtime(&mut socket, Some(true)).await;
    set_voice_live_talker(&mut socket, Some(true)).await;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("unused");
    add_speech_models_priced(
        &mut socket,
        &upstream.base_url,
        &["gpt-realtime"],
        realtime_image_pricing(),
        false,
    )
    .await;
    let (base, provider_task) = scripted_provider(vec![
        tool("screenshot", json!({})),
        tool("screenshot", json!({})),
        text("All done."),
    ])
    .await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "take over the screen",
                Some(dialog_tool(
                    "tool_1",
                    "call_1",
                    "pause_or_stop_work",
                    json!({"action": "pause_screen"}),
                )),
            ),
            dialog_turn(
                10_000,
                "still there",
                Some(dialog_message("turn_2", "Still here.", 80)),
            ),
        ],
        vec![
            dialog_message("item_2", "You have control now.", 100),
            dialog_message("item_3", "It is finished.", 100),
        ],
    );
    let (mut voice, _) = open_native_voice(&running, &token, chat).await;

    // The pause tool tells the UI to open the screen and never renders a
    // waiting card.
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("take over the screen"));
    let mut control_frames = Vec::new();
    let deadline = wait_deadline();
    loop {
        let frame = tokio::time::timeout_at(deadline, voice.next())
            .await
            .expect("the pause answer completes");
        match frame.kind() {
            "screen_control" => control_frames.push(frame.text().clone()),
            "waiting" => panic!(
                "no waiting card while the user controls the screen: {:?}",
                frame.text()
            ),
            "done" => break,
            _ => {}
        }
    }
    assert_eq!(control_frames.len(), 1, "{control_frames:?}");
    assert_eq!(control_frames[0]["controlled"], json!(true));
    assert_eq!(control_frames[0]["open_screen"], json!(true));
    let messages = chat_messages(&mut socket, chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["take over the screen", "You have control now."],
        "{messages:?}"
    );

    // A Run starts while the user holds the screen: it stands aside with
    // `reason = control`, no card or waiting frame renders, and the Run's
    // screenshot never reaches the Computer.
    let _ = send_chat_message(&mut socket, chat, "do work on screen").await;
    let messages = chat_messages(&mut socket, chat).await;
    let run: Id = messages
        .iter()
        .rev()
        .find_map(|message| serde_json::from_value::<Id>(message["run"].clone()).ok())
        .expect("the Run");
    let deadline = wait_deadline();
    loop {
        let shown = show_run(&mut socket, run).await;
        if shown["status"] == json!("waiting") && shown["waiting"]["reason"] == json!("control") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Run stands aside for the controlled screen: {shown}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    voice.send(json!({"type": "ping"})).await;
    let mut seen = Vec::new();
    let deadline = wait_deadline();
    loop {
        let frame = tokio::time::timeout_at(deadline, voice.next())
            .await
            .expect("a pong");
        seen.push(frame.kind().to_owned());
        if frame.kind() == "pong" {
            break;
        }
    }
    assert!(
        !seen.iter().any(|kind| kind == "waiting"),
        "a control pause is not a waiting card: {seen:?}"
    );

    // The microphone stays live: small talk is still heard and recorded.
    voice.send_pcm(pcm(50)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("still there"));
    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut socket, chat).await;
        if texts_of(&messages).contains(&"Still here.") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the small talk response is recorded while the user controls the screen"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Releasing control returns the screen once and lets the Run continue:
    // its fresh screenshot reaches the Computer and the Run finishes.
    voice.send(json!({"type": "release_screen_control"})).await;
    let deadline = wait_deadline();
    let released = loop {
        let frame = tokio::time::timeout_at(deadline, voice.next())
            .await
            .expect("the release is announced");
        if frame.kind() == "screen_control" {
            break frame.text().clone();
        }
    };
    assert_eq!(released["controlled"], json!(false), "{released}");
    let action = tokio::time::timeout(Duration::from_secs(10), answer_screen_action(&mut device))
        .await
        .expect("the resumed Run takes a fresh screenshot");
    assert!(matches!(action, WireAction::Screen { .. }), "{action:?}");
    voice.until("done").await;
    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");

    // A second release while nobody controls the screen changes nothing.
    voice.send(json!({"type": "release_screen_control"})).await;
    assert_no_frame(&mut voice, "screen_control").await;

    let messages = chat_messages(&mut socket, chat).await;
    let texts = texts_of(&messages);
    for expected in [
        "take over the screen",
        "You have control now.",
        "do work on screen",
        "still there",
        "Still here.",
        "All done.",
    ] {
        assert!(
            texts.contains(&expected),
            "missing {expected:?} in {texts:?}"
        );
    }
    assert_eq!(user_messages(&messages).len(), 3, "{texts:?}");

    voice.close().await;
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_stop_run_cancels_the_active_run_and_keeps_the_call_open() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Slow reply."]);
    let (arrived, release) = fixture.upstream.hold_reply_after(0);
    let _ = send_chat_message(&mut fixture.socket, chat, "do work").await;
    tokio::time::timeout(Duration::from_secs(10), arrived.notified())
        .await
        .expect("the Run reached its held reply");
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "stop it",
                Some(dialog_tool(
                    "tool_1",
                    "call_stop_1",
                    "pause_or_stop_work",
                    json!({"action": "stop_run"}),
                )),
            ),
            dialog_turn(
                10_000,
                "stop again",
                Some(dialog_tool(
                    "tool_2",
                    "call_stop_2",
                    "pause_or_stop_work",
                    json!({"action": "stop_run"}),
                )),
            ),
        ],
        vec![
            dialog_message("item_2", "Stopped it.", 80),
            dialog_message("item_3", "Nothing is running.", 80),
        ],
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;
    let messages = chat_messages(&mut fixture.socket, chat).await;
    let run: Id = messages
        .iter()
        .rev()
        .find_map(|message| serde_json::from_value::<Id>(message["run"].clone()).ok())
        .expect("the Run");

    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("stop it"));
    wait_until(|| {
        fixture.upstream.dialog_tool_outputs().iter().any(|item| {
            item["output"]
                .as_str()
                .is_some_and(|output| output.contains("\"stopped\""))
        })
    })
    .await;
    release.notify_one();
    voice.until("done").await;
    let deadline = wait_deadline();
    loop {
        let shown = show_run(&mut fixture.socket, run).await;
        if shown["status"] == json!("cancelled") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Run is cancelled: {shown}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // A second stop with no active Run reports it and the call stays open.
    voice.send_pcm(pcm(50)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("stop again"));
    voice.until("done").await;
    let outputs: Vec<String> = fixture
        .upstream
        .dialog_tool_outputs()
        .iter()
        .filter_map(|item| item["output"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(outputs.len(), 2, "{outputs:?}");
    assert!(outputs[0].contains("\"stopped\""), "{outputs:?}");
    assert!(outputs[1].contains("no_active_run"), "{outputs:?}");
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;

    let messages = chat_messages(&mut fixture.socket, chat).await;
    let texts = texts_of(&messages);
    for expected in [
        "do work",
        "stop it",
        "Stopped it.",
        "stop again",
        "Nothing is running.",
    ] {
        assert!(
            texts.contains(&expected),
            "missing {expected:?} in {texts:?}"
        );
    }
    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_barge_during_inspect_delivers_the_late_output_without_a_response() {
    let (_directory, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    set_voice_realtime(&mut socket, Some(true)).await;
    set_voice_live_talker(&mut socket, Some(true)).await;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("unused");
    add_speech_models_priced(
        &mut socket,
        &upstream.base_url,
        &["gpt-realtime"],
        realtime_image_pricing(),
        false,
    )
    .await;
    let (base, provider_task) = scripted_provider(vec![text("unused")]).await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let mut viewer = open_viewer(&running, bot, &token).await;
    let _ = next_screen_open(&mut device).await;
    upstream.script_dialog(
        vec![dialog_turn(
            100,
            "look now",
            Some(dialog_tool(
                "tool_1",
                "call_1",
                "inspect_screen",
                json!({"question": "What is shown?"}),
            )),
        )],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(&running, &token, chat).await;
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("look now"));

    // The screenshot is in flight; the listener interrupts before it returns.
    let (id, action) = match next_host_frame(&mut device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected the screenshot action, got {other:?}"),
    };
    assert!(matches!(action, WireAction::Screen { .. }), "{action:?}");
    voice.send(json!({"type": "barge_in"})).await;
    // Wait for the barge to settle the conversation to listening before the
    // late result arrives, so the cancellation is acknowledged in order.
    let deadline = wait_deadline();
    loop {
        let frame = tokio::time::timeout_at(deadline, voice.next())
            .await
            .expect("the barge settles");
        if frame.kind() == "state" && frame.text()["state"] == json!("listening") {
            break;
        }
    }
    send_device(
        &mut device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("screenshot 2x2 (a JPEG)"),
            picture: Some(worker_picture()),
            ui_preview: None,
        },
    )
    .await;

    // The late result still satisfies the tool call, but it never asks for a
    // response or speaks after the barge.
    wait_until(|| {
        upstream.dialog_tool_outputs().iter().any(|item| {
            item["output"]
                .as_str()
                .is_some_and(|output| output.contains("status: ok"))
        })
    })
    .await;
    assert_eq!(
        upstream.dialog_response_creates(),
        0,
        "a late tool result does not force a response"
    );
    assert_no_frame(&mut voice, "speaking").await;
    let messages = chat_messages(&mut socket, chat).await;
    assert_eq!(texts_of(&messages), vec!["look now"], "{messages:?}");

    voice.close().await;
    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_qwen_session_speaks_small_talk_and_records_one_turn() {
    let mut fixture = native_qwen_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "hello qwen",
            Some(dialog_message("out_1", "Hi from Qwen.", 80)),
        )],
        Vec::new(),
    );
    let (mut voice, _) = open_native_qwen_voice(running, &fixture.token, chat).await;

    // The adapter used the Qwen endpoint with its model query and Bearer key,
    // sent no OpenAI-Beta header, and kept the nested tool schema and default
    // voice Tina. `inspect_screen` is OpenAI-only.
    let requests = fixture.upstream.qwen_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    let query = requests[0]["query"].as_str().unwrap_or_default();
    assert!(
        query.contains("model=qwen3.5-omni-flash-realtime"),
        "{requests:?}"
    );
    assert_eq!(
        requests[0]["authorization"],
        json!("Bearer sk-voice-test"),
        "{requests:?}"
    );
    assert!(requests[0]["beta"].is_null(), "{requests:?}");
    let updates = fixture.upstream.dialog_updates();
    assert_eq!(updates.len(), 1, "{updates:?}");
    let session = &updates[0]["session"];
    assert_eq!(session["voice"], json!("Tina"), "{session}");
    assert_eq!(
        session["audio"]["input"]["format"]["sample_rate"],
        json!(16000),
        "{session}"
    );
    assert_eq!(
        session["audio"]["output"]["format"]["sample_rate"],
        json!(24000),
        "{session}"
    );
    let tools: Vec<&str> = session["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| {
            tool["function"]["name"]
                .as_str()
                .expect("a nested tool name")
        })
        .collect();
    assert_eq!(tools, vec!["delegate_to_bot", "pause_or_stop_work"]);

    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("hello qwen"));
    voice.until("done").await;

    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["hello qwen", "Hi from Qwen."],
        "{messages:?}"
    );
    assert_eq!(user_messages(&messages).len(), 1);
    {
        let state = running.test_fields().state.read().unwrap();
        assert!(
            state.runs.values().all(|run| run.chat != chat),
            "small talk writes no Run"
        );
    }

    // Qwen usage maps text/audio details into one speech row priced at the
    // declared Qwen rates.
    let rows = ledger_rows(running, fixture.owner).await;
    assert_eq!(rows.len(), 1, "one response, one ledger row: {rows:?}");
    let row = &rows[0];
    assert_eq!(row.call_kind, UsageCallKind::Speech);
    assert_eq!(row.model_name, "qwen3.5-omni-flash-realtime");
    assert_eq!(row.bot_id, Some(fixture.bot));
    assert_eq!(row.run_id, None);
    assert_eq!(row.usage.uncached_input, 120);
    assert_eq!(row.usage.cache_read, 0);
    assert_eq!(row.usage.output, 60);
    assert_eq!(row.cost_micro_usd, 1_379, "{row:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_qwen_delegate_writes_one_user_message_and_run() {
    let mut fixture = native_qwen_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Qwen run reply."]);
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "please check the tests",
            Some(dialog_tool_call("call_item", "call_1", "check the tests")),
        )],
        vec![
            dialog_message("out_transition", "On it.", 60),
            dialog_message("out_conclusion", "All done.", 60),
        ],
    );
    let (mut voice, _) = open_native_qwen_voice(running, &fixture.token, chat).await;
    voice.send_pcm(pcm(200)).await;
    let (final_transcript, _) = voice.until("final_transcript").await;
    assert_eq!(final_transcript["text"], json!("please check the tests"));

    wait_until(|| !fixture.upstream.dialog_tool_outputs().is_empty()).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    let output: Value =
        serde_json::from_str(outputs[0]["output"].as_str().unwrap()).expect("the tool output JSON");
    assert_eq!(output["status"], json!("ok"), "{output}");
    let run_id: Id = serde_json::from_value(output["run_id"].clone()).unwrap();

    let (transition, _) = voice.until("speaking").await;
    assert_eq!(transition["seq"], json!(1), "{transition}");
    let (transition_end, _) = voice.until("audio_end").await;
    assert_eq!(transition_end["seq"], json!(1));
    let (conclusion, _) = voice.until("speaking").await;
    assert_eq!(conclusion["seq"], json!(2), "{conclusion}");
    let (conclusion_end, _) = voice.until("audio_end").await;
    assert_eq!(conclusion_end["seq"], json!(2));
    voice.until("done").await;
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));

    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["check the tests", "Qwen run reply."],
        "{messages:?}"
    );
    assert_eq!(user_messages(&messages).len(), 1);
    let run: Id = serde_json::from_value(messages[0]["run"].clone()).expect("the Run");
    assert_eq!(run, run_id);
    let shown = wait_run(&mut fixture.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_qwen_barge_cancels_without_a_truncate_frame() {
    let mut fixture = native_qwen_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    let (_paused, _release) = fixture.upstream.pause_dialog_before_done();
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "speak long",
            Some(dialog_message("out_1", "Long answer.", 200)),
        )],
        Vec::new(),
    );
    let (mut voice, _) = open_native_qwen_voice(running, &fixture.token, chat).await;

    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("speak long"));
    let (speaking, _) = voice.until("speaking").await;
    assert_eq!(speaking["seq"], json!(1));

    // Qwen documents no `conversation.item.truncate`: the Talker still
    // cancels the active response and marks its own output truncated.
    voice.send(json!({"type": "barge_in"})).await;
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1));
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("listening"));
    wait_until(|| fixture.upstream.dialog_cancels() >= 1).await;
    assert!(
        fixture.upstream.dialog_truncates().is_empty(),
        "Qwen sessions never send conversation.item.truncate"
    );

    // Only the final User words are recorded; the unplayed assistant reply is
    // not written.
    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut fixture.socket, chat).await;
        if !texts_of(&messages).is_empty() {
            assert_eq!(texts_of(&messages), vec!["speak long"], "{messages:?}");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the interrupted User turn is recorded"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_qwen_without_realtime_pricing_stays_on_cascade() {
    let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
    set_voice_live_talker(&mut fixture.socket, Some(true)).await;
    // The Qwen model exists but carries no realtime pricing, so it is not a
    // native candidate and the same socket opens on Cascade.
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["qwen3.5-omni-flash-realtime"],
        speech_pricing(),
        false,
    )
    .await;
    let (voice, ready) = open_voice_query(
        &fixture.running,
        &fixture.token,
        &native_query(fixture.chat),
    )
    .await;
    assert_eq!(ready["engine"], json!("cascade"), "{ready}");
    assert_eq!(fixture.upstream.qwen_requests().len(), 0);
    assert_eq!(fixture.upstream.dialog_sessions(), 0);

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_qwen_injected_context_response_refuses_tool_calls_without_followup() {
    let mut fixture = native_qwen_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Bot finished work."]);
    // When the Bot Run finishes, the Talker injects its conclusion with
    // `speak = true`. Script the Qwen-Omni mock to emit a `delegate_to_bot`
    // tool call during that injected context response.
    fixture.upstream.script_dialog(
        Vec::new(),
        vec![dialog_tool(
            "inj_tool_1",
            "call_injected",
            "delegate_to_bot",
            json!({"instruction": "should never run"}),
        )],
    );
    let (mut voice, _) = open_native_qwen_voice(running, &fixture.token, chat).await;

    let _ = send_chat_message(&mut fixture.socket, chat, "trigger run").await;
    wait_until(|| !fixture.upstream.dialog_tool_outputs().is_empty()).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    assert_eq!(outputs[0]["call_id"], json!("call_injected"), "{outputs:?}");
    let output: Value =
        serde_json::from_str(outputs[0]["output"].as_str().unwrap()).expect("tool output JSON");
    assert_eq!(
        output,
        json!({"status": "rejected", "reason": "tools_disabled_for_context_announcement"}),
        "{output}"
    );

    // Ensure the Talker stays healthy and did not request a follow-up response.
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;
    assert_eq!(
        fixture.upstream.dialog_response_creates(),
        1,
        "only the injected context requested a response; refused tool output sent respond=false"
    );

    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(
        texts_of(&messages),
        vec!["trigger run", "Bot finished work."],
        "refused delegate_to_bot wrote no second Message or Run"
    );
    assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_switch_to_cascade_hydrates_screen_control_and_isolates_foreign_disconnect() {
    let (_directory, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    set_voice_realtime(&mut socket, Some(true)).await;
    set_voice_live_talker(&mut socket, Some(true)).await;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("unused");
    add_speech_models(&mut socket, &upstream.base_url, &["whisper-1", "tts-1"]).await;
    add_speech_models_priced(
        &mut socket,
        &upstream.base_url,
        &["gpt-realtime"],
        realtime_image_pricing(),
        false,
    )
    .await;
    let (base, provider_task) = scripted_provider(vec![text("unused")]).await;
    let (bot, chat, device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot,
            access: neha::record::BotAccess::Everyone,
        }),
    )
    .await;

    // A second user opens their own Chat with the shared Bot.
    let joined = join(&running, &invite, "Member", "pw").await;
    let member_token = joined["token"].as_str().unwrap().to_owned();
    let mut member_socket = open_socket(&running, &member_token).await;
    set_voice_realtime(&mut member_socket, Some(true)).await;
    set_voice_live_talker(&mut member_socket, Some(true)).await;
    let opened = command(&mut member_socket, Id::new(), CommandCall::ChatOpen { bot }).await;
    let member_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();

    upstream.script_dialog(
        vec![dialog_turn(
            100,
            "take over the screen",
            Some(dialog_tool(
                "tool_1",
                "call_1",
                "pause_or_stop_work",
                json!({"action": "pause_screen"}),
            )),
        )],
        vec![dialog_message("item_2", "You have control now.", 80)],
    );
    let (mut voice, _) = open_native_voice(&running, &token, chat).await;
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("take over the screen"));
    let (control, _) = voice.until("screen_control").await;
    assert_eq!(control["controlled"], json!(true), "{control}");
    assert_eq!(control["open_screen"], json!(true), "{control}");
    voice.until("done").await;

    let owner = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account
        .id;
    let computer = running.test_fields().state.read().unwrap().bots[&bot].computer;
    assert!(running.test_fields().screens.holds(computer, bot, owner));

    // A foreign user connecting and disconnecting a voice session on the same
    // Bot neither sees `screen_control { controlled: true }` nor drops the
    // owner's active voice control lease into grace.
    let (mut member_voice, _) = open_native_voice(&running, &member_token, member_chat).await;
    member_voice.send(json!({"type": "ping"})).await;
    let deadline = wait_deadline();
    loop {
        let frame = tokio::time::timeout_at(deadline, member_voice.next())
            .await
            .expect("member pong");
        assert_ne!(
            frame.kind(),
            "screen_control",
            "foreign user must not receive owner's screen_control state: {:?}",
            frame.text()
        );
        if frame.kind() == "pong" {
            break;
        }
    }
    member_voice.close().await;
    let held = running
        .test_fields()
        .screens
        .held_screen(computer, bot)
        .expect("owner lease remains held after foreign disconnect");
    assert!(
        !held.in_grace(),
        "foreign disconnect must not end owner's live voice control session"
    );

    // Switching the owner from Native to Cascade while voice screen control is
    // active re-emits `ScreenControl { controlled: true, open_screen: false }`
    // right after `EngineChanged`.
    set_voice_live_talker(&mut socket, Some(false)).await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    let (hydrated, _) = voice.until("screen_control").await;
    assert_eq!(hydrated["controlled"], json!(true), "{hydrated}");
    assert_eq!(hydrated["open_screen"], json!(false), "{hydrated}");

    voice.close().await;
    member_socket.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
    drop(_directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_rapid_speech_pairs_two_turns_strictly_by_item_id() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    // Turn 1's response finishes and its delayed transcript (`in_1`) arrives
    // only after Turn 2's speech marker (`in_2`) has already started a fresh
    // turn. Each turn must keep its own transcript and output item.
    fixture.upstream.script_dialog(
        vec![
            dialog_turn_late_transcript(
                100,
                "first request",
                Some(dialog_message("out_1", "First answer.", 60)),
            ),
            dialog_turn(
                12_000,
                "second request",
                Some(dialog_message("out_2", "Second answer.", 60)),
            ),
        ],
        Vec::new(),
    );
    fixture.upstream.defer_late_transcripts();
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    // Turn 1 finishes and its delayed transcript is still held while the
    // browser plays its answer to completion.
    voice.send_pcm(pcm(200)).await;
    voice.until("done").await;
    voice
        .send(json!({"type": "playback", "seq": 1, "played_ms": 60}))
        .await;

    // Turn 2's speech marker arrives first; only then does Turn 1's delayed
    // transcript arrive, followed by Turn 2's transcript and answer.
    voice.send_pcm(pcm(200)).await;
    let (first, _) = voice.until("final_transcript").await;
    assert_eq!(first["text"], json!("first request"), "{first}");
    let (second, _) = voice.until("final_transcript").await;
    assert_eq!(second["text"], json!("second request"), "{second}");
    voice.until("done").await;

    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut fixture.socket, chat).await;
        if texts_of(&messages).len() == 4 {
            assert_eq!(
                texts_of(&messages),
                vec![
                    "first request",
                    "First answer.",
                    "second request",
                    "Second answer."
                ],
                "rapid turns must record in utterance order, each user with its own answer: {messages:?}"
            );
            assert!(
                messages.iter().all(|message| message["run"].is_null()),
                "rapid small talk writes no Run: {messages:?}"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "both rapid turns must be recorded: {messages:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    voice.close().await;
    shutdown(fixture).await;
}

/// Counts the image parts the fake dialog has received in conversation items.
fn image_context_count(upstream: &FakeUpstream) -> usize {
    upstream
        .dialog_contexts()
        .iter()
        .map(|item| {
            item["content"].as_array().map_or(0, |content| {
                content
                    .iter()
                    .filter(|part| part["type"] == "input_image")
                    .count()
            })
        })
        .sum()
}

#[tokio::test(flavor = "multi_thread")]
async fn native_exit_records_ready_pending_turns_before_the_open_turn() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.defer_late_transcripts();
    fixture.upstream.script_dialog(
        vec![
            dialog_turn_without_transcript(100, Some(dialog_message("out_1", "First answer.", 60))),
            dialog_turn_late_transcript(
                12_000,
                "second request",
                Some(dialog_message("out_2", "Second answer.", 60)),
            ),
            dialog_turn(20_000, "third request", None),
        ],
        Vec::new(),
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    // Turn 1 completes without a transcript and waits in the pending queue.
    voice.send_pcm(pcm(200)).await;
    voice.until("done").await;
    // Turn 2 completes before its delayed transcript arrives.
    voice.send_pcm(pcm(200)).await;
    voice.until("done").await;
    voice
        .send(json!({"type": "playback", "seq": 2, "played_ms": 60}))
        .await;
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;
    // Turn 3's speech marker flushes turn 2's transcript, but turn 2 stays
    // queued behind turn 1 (which still has no transcript).
    voice.send_pcm(pcm(200)).await;
    let deadline = wait_deadline();
    loop {
        let (transcript, _) = voice.until("final_transcript").await;
        if transcript["text"] == json!("third request") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the third transcript must arrive: {transcript}"
        );
    }
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;
    voice.close().await;

    // Exit writes the ready pending turn before the open turn, and skips the
    // pending turn whose transcript never arrived.
    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut fixture.socket, chat).await;
        let texts = texts_of(&messages);
        if texts.len() == 3 {
            assert_eq!(
                texts,
                vec!["second request", "Second answer.", "third request"],
                "ready pending turns must record before the open turn: {messages:?}"
            );
            assert!(
                messages.iter().all(|message| message["run"].is_null()),
                "small talk writes no Run: {messages:?}"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the pending and open turns must record on exit: {messages:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_late_tool_call_after_injected_barge_is_rejected_without_side_effects() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Run finished."]);
    let (chat_arrived, chat_release) = fixture.upstream.hold_reply_after(0);
    fixture.upstream.script_dialog(
        vec![dialog_turn_with_late_tool_call(
            100,
            "stop",
            "resp_0",
            "tool_stale",
            "call_stale",
            "delegate_to_bot",
            json!({"instruction": "do something else"}),
        )],
        vec![dialog_tool(
            "tool_injected",
            "call_injected",
            "delegate_to_bot",
            json!({"instruction": "do injected work"}),
        )],
    );
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;
    let _ = send_chat_message(&mut fixture.socket, chat, "do work").await;
    let run = run_of_message(&mut fixture.socket, chat).await;
    tokio::time::timeout(Duration::from_secs(10), chat_arrived.notified())
        .await
        .expect("the Run reached its held reply");

    // The injected conclusion creates response resp_0 and holds it before its
    // first output item.
    let (paused_arrived, _paused_release) = fixture.upstream.pause_dialog_before_output();
    chat_release.notify_one();
    let shown = wait_run(&mut fixture.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    tokio::time::timeout(Duration::from_secs(10), paused_arrived.notified())
        .await
        .expect("the injected response reached its created pause");

    // The listener barges in. InputStarted clears the injected response
    // tracking, then a late tool call for resp_0 arrives.
    voice.send_pcm(pcm(200)).await;
    wait_until(|| !fixture.upstream.dialog_tool_outputs().is_empty()).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    let rejected: Value =
        serde_json::from_str(outputs[0]["output"].as_str().expect("the tool output")).unwrap();
    assert_eq!(
        rejected,
        json!({"status": "rejected", "reason": "stale_response"}),
        "{outputs:?}"
    );
    assert_eq!(
        fixture.upstream.dialog_response_creates(),
        1,
        "the stale tool call must not request a follow-up response"
    );

    // No new Run or Message was written by the stale delegate.
    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut fixture.socket, chat).await;
        let texts = texts_of(&messages);
        if texts.len() == 2 {
            assert_eq!(
                texts,
                vec!["do work", "Run finished."],
                "the stale tool call writes no Message: {messages:?}"
            );
            assert_eq!(user_messages(&messages).len(), 1, "{messages:?}");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "only the original Run messages may record: {messages:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    {
        let state = running.test_fields().state.read().unwrap();
        assert!(
            state.runs.values().all(|run| run.chat != chat),
            "the stale delegate must start no Run"
        );
    }

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_late_screen_tool_after_injected_barge_keeps_control_and_normal_tools_run() {
    let mut fixture = worker_voice_fixture(false).await;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Run finished."]);
    let (chat_arrived, chat_release) = fixture.upstream.hold_reply_after(0);
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "take over the screen",
                Some(dialog_tool(
                    "tool_pause",
                    "call_pause",
                    "pause_or_stop_work",
                    json!({"action": "pause_screen"}),
                )),
            ),
            dialog_turn_with_late_tool_call(
                12_000,
                "stop",
                "resp_2",
                "tool_stale",
                "call_stale",
                "pause_or_stop_work",
                json!({"action": "resume_screen"}),
            ),
            dialog_turn(
                19_200,
                "give it back",
                Some(dialog_tool(
                    "tool_resume",
                    "call_resume",
                    "pause_or_stop_work",
                    json!({"action": "resume_screen"}),
                )),
            ),
        ],
        vec![
            dialog_message("out_ack", "You have control now.", 60),
            dialog_tool(
                "tool_injected",
                "call_injected",
                "pause_or_stop_work",
                json!({"action": "resume_screen"}),
            ),
            dialog_message("out_done", "Returned to the Bot.", 60),
        ],
    );
    let (mut voice, _) = open_native_voice(&fixture.running, &fixture.token, chat).await;
    let _ = send_chat_message(&mut fixture.socket, chat, "do work").await;
    let run = run_of_message(&mut fixture.socket, chat).await;
    tokio::time::timeout(Duration::from_secs(10), chat_arrived.notified())
        .await
        .expect("the Run reached its held reply");
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("take over the screen"));
    let deadline = wait_deadline();
    loop {
        let frame = tokio::time::timeout_at(deadline, voice.next())
            .await
            .expect("the pause answer starts");
        if frame.kind() == "screen_control"
            && frame.text()["controlled"] == json!(true)
            && frame.text()["open_screen"] == json!(true)
        {
            break;
        }
    }
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1), "{audio_end}");
    let (state, _) = voice.until("state").await;
    assert!(
        matches!(state["state"].as_str(), Some("thinking" | "listening")),
        "{state}"
    );
    wait_until(|| !fixture.upstream.dialog_tool_outputs().is_empty()).await;

    // The injected conclusion (resp_2) is held before its first output item.
    let (paused_arrived, _paused_release) = fixture.upstream.pause_dialog_before_output();
    chat_release.notify_one();
    let shown = wait_run(&mut fixture.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    tokio::time::timeout(Duration::from_secs(10), paused_arrived.notified())
        .await
        .expect("the injected response reached its created pause");

    // The listener barges in; the Provider still emits resp_2's tool call
    // tagged with resp_2 after InputStarted cleared its tracking.
    voice.send_pcm(pcm(200)).await;
    wait_until(|| fixture.upstream.dialog_tool_outputs().len() >= 2).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    let stale: Value =
        serde_json::from_str(outputs[1]["output"].as_str().expect("the tool output")).unwrap();
    assert_eq!(
        stale,
        json!({"status": "rejected", "reason": "stale_response"}),
        "{outputs:?}"
    );
    wait_until(|| fixture.upstream.dialog_cancels() >= 1).await;
    assert_no_frame(&mut voice, "screen_control").await;
    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut fixture.socket, chat).await;
        let texts = texts_of(&messages);
        if texts.len() == 4 {
            assert_eq!(
                texts,
                vec![
                    "do work",
                    "take over the screen",
                    "You have control now.",
                    "Run finished."
                ],
                "the stale resume writes no Message: {messages:?}"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "only the pause, acknowledgement and Run messages may record: {messages:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // A normal user response still executes its tool and releases the screen.
    voice.send_pcm(pcm(200)).await;
    wait_until(|| fixture.upstream.dialog_tool_outputs().len() >= 3).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    let resumed: Value =
        serde_json::from_str(outputs[2]["output"].as_str().expect("the tool output")).unwrap();
    assert_ne!(
        resumed,
        json!({"status": "rejected", "reason": "stale_response"}),
        "{outputs:?}"
    );
    let deadline = wait_deadline();
    loop {
        let frame = tokio::time::timeout_at(deadline, voice.next())
            .await
            .expect("the resume answer");
        if frame.kind() == "screen_control" {
            assert_eq!(
                frame.text()["controlled"],
                json!(false),
                "{:?}",
                frame.text()
            );
            break;
        }
    }
    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut fixture.socket, chat).await;
        if texts_of(&messages).contains(&"Returned to the Bot.") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the normal tool follow-up must record: {messages:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    voice.close().await;
    shutdown_worker_voice(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_cached_inspect_refuses_quota_before_sending_image() {
    let mut fixture = image_worker_voice_fixture().await;
    let chat = fixture.chat;
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "what is on my screen?",
                Some(dialog_tool(
                    "tool_1",
                    "call_cached",
                    "inspect_screen",
                    json!({"question": "What is shown?"}),
                )),
            ),
            dialog_turn(
                12_000,
                "look again",
                Some(dialog_tool(
                    "tool_2",
                    "call_cached",
                    "inspect_screen",
                    json!({"question": "What is shown?"}),
                )),
            ),
        ],
        vec![
            dialog_message("item_2", "It shows a tiny picture.", 100),
            dialog_message("item_3", "Again: a tiny picture.", 100),
        ],
    );
    let (mut voice, ready) = open_native_voice(&fixture.running, &fixture.token, chat).await;
    assert_eq!(ready["engine"], json!("native"), "{ready}");
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("what is on my screen?"));
    let action = tokio::time::timeout(
        Duration::from_secs(10),
        answer_screen_picture(&mut fixture.device),
    )
    .await
    .expect("the inspection takes a screenshot");
    assert!(matches!(action, WireAction::Screen { .. }), "{action:?}");
    wait_until(|| !fixture.upstream.dialog_tool_outputs().is_empty()).await;
    wait_until(|| image_context_count(&fixture.upstream) == 1).await;
    voice.until("done").await;

    // The first inspection settled; a $0 quota now refuses any further image.
    command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;
    voice.send_pcm(pcm(200)).await;
    wait_until(|| fixture.upstream.dialog_tool_outputs().len() >= 2).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    let refused: Value =
        serde_json::from_str(outputs[1]["output"].as_str().expect("the tool output")).unwrap();
    assert_eq!(
        refused,
        json!({"status": "error", "code": "quota"}),
        "a cached screenshot must still pass the quota precheck: {outputs:?}"
    );
    assert_eq!(
        image_context_count(&fixture.upstream),
        1,
        "the refused cached inspection must not attach another image: {:?}",
        fixture.upstream.dialog_contexts()
    );
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    assert_eq!(changed["reason"], json!("unavailable"), "{changed}");

    voice.close().await;
    shutdown_image_worker_voice(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_cached_inspect_arms_image_allowance_for_exit_billing() {
    let mut fixture = image_worker_voice_fixture().await;
    let chat = fixture.chat;
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "what is on my screen?",
                Some(dialog_tool(
                    "tool_1",
                    "call_cached",
                    "inspect_screen",
                    json!({"question": "What is shown?"}),
                )),
            ),
            dialog_turn(
                12_000,
                "look again",
                Some(dialog_tool(
                    "tool_2",
                    "call_cached",
                    "inspect_screen",
                    json!({"question": "What is shown?"}),
                )),
            ),
        ],
        vec![
            dialog_message("item_2", "It shows a tiny picture.", 100),
            dialog_message("item_3", "Again: a tiny picture.", 100),
        ],
    );
    let (mut voice, ready) = open_native_voice(&fixture.running, &fixture.token, chat).await;
    assert_eq!(ready["engine"], json!("native"), "{ready}");
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("what is on my screen?"));
    let action = tokio::time::timeout(
        Duration::from_secs(10),
        answer_screen_picture(&mut fixture.device),
    )
    .await
    .expect("the inspection takes a screenshot");
    assert!(matches!(action, WireAction::Screen { .. }), "{action:?}");
    wait_until(|| !fixture.upstream.dialog_tool_outputs().is_empty()).await;
    wait_until(|| image_context_count(&fixture.upstream) == 1).await;
    voice.until("done").await;

    // Skip the duplicate tool-call response (resp_2) and hold its follow-up
    // (resp_3) before response.done so the armed allowance is still pending
    // when the session closes.
    let (paused_arrived, _paused_release) = fixture
        .upstream
        .pause_dialog_after(1, DialogPausePoint::ResponseDone);
    voice.send_pcm(pcm(200)).await;
    wait_until(|| fixture.upstream.dialog_tool_outputs().len() >= 2).await;
    wait_until(|| image_context_count(&fixture.upstream) == 2).await;
    tokio::time::timeout(Duration::from_secs(10), paused_arrived.notified())
        .await
        .expect("the cached inspection follow-up reached its response.done pause");
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(2), "{audio_end}");

    voice.close().await;
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    let last = speech.last().expect("the exit fallback row");
    assert!(
        last.usage.uncached_input >= 4_096,
        "the cached screenshot's armed allowance must be billed on exit: {speech:?}"
    );
    assert!(
        last.cost_micro_usd >= 20_480,
        "the cached screenshot must bill its image tokens on exit: {speech:?}"
    );
    shutdown_image_worker_voice(fixture).await;
}

/// One Space with a paired fake worker (Screen available) and every Provider
/// at the fake upstream, with one native realtime dialog Model available.
struct WorkerVoiceFixture {
    _directory: tempfile::TempDir,
    running: Running,
    socket: Socket,
    token: String,
    upstream: FakeUpstream,
    chat: Id,
    device: Socket,
    supervisor_task: tokio::task::JoinHandle<()>,
}

async fn worker_voice_fixture(qwen: bool) -> WorkerVoiceFixture {
    let (directory, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    set_voice_realtime(&mut socket, Some(true)).await;
    set_voice_live_talker(&mut socket, Some(true)).await;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("unused");
    let (_bot, chat, device) = worker_bot(
        &mut socket,
        &running,
        &tokens,
        upstream.base_url.clone(),
        false,
    )
    .await;
    if qwen {
        add_speech_models_priced(
            &mut socket,
            &upstream.base_url,
            &["qwen3.5-omni-flash-realtime"],
            qwen_realtime_pricing(),
            false,
        )
        .await;
    } else {
        add_speech_models_priced(
            &mut socket,
            &upstream.base_url,
            &["gpt-realtime"],
            realtime_pricing(),
            false,
        )
        .await;
    }
    WorkerVoiceFixture {
        _directory: directory,
        running,
        socket,
        token,
        upstream,
        chat,
        device,
        supervisor_task,
    }
}

async fn shutdown_worker_voice(fixture: WorkerVoiceFixture) {
    let WorkerVoiceFixture {
        mut device,
        mut socket,
        supervisor_task,
        running,
        ..
    } = fixture;
    device.close(None).await.ok();
    socket.close(None).await.ok();
    supervisor_task.abort();
    running.shutdown().await;
}

/// A worker-backed native voice fixture whose realtime Model prices images,
/// with a watched screen so `inspect_screen` can capture it.
struct ImageWorkerVoiceFixture {
    _directory: tempfile::TempDir,
    running: Running,
    socket: Socket,
    token: String,
    owner: Id,
    upstream: FakeUpstream,
    chat: Id,
    device: Socket,
    viewer: Socket,
    provider_task: tokio::task::JoinHandle<()>,
    supervisor_task: tokio::task::JoinHandle<()>,
}

async fn image_worker_voice_fixture() -> ImageWorkerVoiceFixture {
    let (directory, running, invite, tokens, supervisor_task) = worker_running().await;
    setup_image_worker_voice_fixture(directory, running, invite, tokens, supervisor_task).await
}

async fn image_worker_voice_fixture_with_clock() -> (ImageWorkerVoiceFixture, Arc<ManualClock>) {
    let (supervisor, tokens, supervisor_task) = worker_supervisor().await;
    let directory = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::default());
    let running =
        neha_space::test_support::server::start_fast_with_worker_config_and_clock_for_test(
            test_home(directory.path()),
            0,
            Some(
                neha_space::workers::WorkerConfig::for_test(
                    supervisor,
                    "supervisor-secret",
                    false,
                    Duration::from_secs(3600),
                )
                .with_reconcile_interval(Duration::from_secs(60)),
            ),
            Arc::clone(&clock) as Arc<dyn neha_space::test_support::expiry::Clock>,
        )
        .await
        .unwrap();
    let fixture = setup_image_worker_voice_fixture(
        directory,
        running,
        String::new(),
        tokens,
        supervisor_task,
    )
    .await;
    (fixture, clock)
}

async fn setup_image_worker_voice_fixture(
    directory: tempfile::TempDir,
    running: Running,
    invite: String,
    tokens: WorkerTokens,
    supervisor_task: tokio::task::JoinHandle<()>,
) -> ImageWorkerVoiceFixture {
    let (mut socket, token) = admin(&running, &invite).await;
    set_voice_realtime(&mut socket, Some(true)).await;
    set_voice_live_talker(&mut socket, Some(true)).await;
    let upstream = FakeUpstream::start().await;
    upstream.set_transcript("unused");
    add_speech_models_priced(
        &mut socket,
        &upstream.base_url,
        &["gpt-realtime"],
        realtime_image_pricing(),
        false,
    )
    .await;
    add_speech_models(&mut socket, &upstream.base_url, &["whisper-1"]).await;
    add_speech_models(&mut socket, &upstream.base_url, &["tts-1"]).await;
    let (base, provider_task) = scripted_provider(vec![text("unused")]).await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let viewer = open_viewer(&running, bot, &token).await;
    let _ = next_screen_open(&mut device).await;
    let owner = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account
        .id;
    ImageWorkerVoiceFixture {
        _directory: directory,
        running,
        socket,
        token,
        owner,
        upstream,
        chat,
        device,
        viewer,
        provider_task,
        supervisor_task,
    }
}

async fn shutdown_image_worker_voice(fixture: ImageWorkerVoiceFixture) {
    let ImageWorkerVoiceFixture {
        device,
        mut viewer,
        mut socket,
        provider_task,
        supervisor_task,
        running,
        ..
    } = fixture;
    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

/// Runs one native screen-control turn, starts an external Run whose reply is
/// held, then releases the Run so its `RunFinished` conclusion is injected
/// after the pause acknowledgement has settled while the listener still holds
/// the screen.
async fn native_injected_run_finished(
    socket: &mut Socket,
    voice: &mut Voice,
    chat: Id,
    chat_arrived: Arc<Notify>,
    chat_release: Arc<Notify>,
) {
    let _ = send_chat_message(socket, chat, "do work").await;
    let run = run_of_message(socket, chat).await;
    tokio::time::timeout(Duration::from_secs(10), chat_arrived.notified())
        .await
        .expect("the Run reached its held reply");
    voice.send_pcm(pcm(200)).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(transcript["text"], json!("take over the screen"));
    let mut control_frames = Vec::new();
    let deadline = wait_deadline();
    loop {
        let frame = tokio::time::timeout_at(deadline, voice.next())
            .await
            .expect("the pause answer starts");
        if frame.kind() == "screen_control" {
            control_frames.push(frame.text().clone());
            if frame.text()["controlled"] == json!(true)
                && frame.text()["open_screen"] == json!(true)
            {
                break;
            }
        }
    }
    assert_eq!(control_frames.len(), 1, "{control_frames:?}");

    // Wait for the pause tool's spoken acknowledgement to finish and settle
    // before releasing the Run, so its conclusion is injected into an idle
    // dialog rather than coalesced with the tool follow-up.
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1));
    let (state, _) = voice.until("state").await;
    assert!(
        matches!(state["state"].as_str(), Some("thinking" | "listening")),
        "{state}"
    );
    chat_release.notify_one();
    let shown = wait_run(socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn native_injected_context_announcement_rejects_screen_resume() {
    let mut fixture = worker_voice_fixture(false).await;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Run finished."]);
    let (chat_arrived, chat_release) = fixture.upstream.hold_reply_after(0);
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "take over the screen",
            Some(dialog_tool(
                "tool_pause",
                "call_pause",
                "pause_or_stop_work",
                json!({"action": "pause_screen"}),
            )),
        )],
        vec![
            dialog_message("out_ack", "You have control now.", 60),
            dialog_tool(
                "tool_injected",
                "call_injected",
                "pause_or_stop_work",
                json!({"action": "resume_screen"}),
            ),
        ],
    );
    let (mut voice, _) = open_native_voice(&fixture.running, &fixture.token, chat).await;
    native_injected_run_finished(
        &mut fixture.socket,
        &mut voice,
        chat,
        chat_arrived,
        chat_release,
    )
    .await;

    // The injected conclusion tried `resume_screen`; it was refused without
    // releasing the listener's control or emitting a released frame.
    wait_until(|| fixture.upstream.dialog_tool_outputs().len() >= 2).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    assert_eq!(outputs.len(), 2, "{outputs:?}");
    let rejected: Value =
        serde_json::from_str(outputs[1]["output"].as_str().expect("the tool output")).unwrap();
    assert_eq!(
        rejected,
        json!({"status": "rejected", "reason": "tools_disabled_for_context_announcement"}),
        "{rejected}"
    );
    assert_no_frame(&mut voice, "screen_control").await;

    // Releasing the screen ourselves still works: the session stayed alive.
    voice.send(json!({"type": "release_screen_control"})).await;
    let deadline = wait_deadline();
    loop {
        let frame = tokio::time::timeout_at(deadline, voice.next())
            .await
            .expect("the release answer");
        if frame.kind() == "screen_control" {
            assert_eq!(
                frame.text()["controlled"],
                json!(false),
                "{:?}",
                frame.text()
            );
            break;
        }
    }

    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut fixture.socket, chat).await;
        if texts_of(&messages).len() == 4 {
            assert_eq!(
                texts_of(&messages),
                vec![
                    "do work",
                    "take over the screen",
                    "You have control now.",
                    "Run finished."
                ],
                "the rejected tool writes no Message: {messages:?}"
            );
            assert_eq!(user_messages(&messages).len(), 2, "{messages:?}");
            assert_eq!(user_messages(&messages)[0]["text"], json!("do work"));
            assert_eq!(
                user_messages(&messages)[1]["text"],
                json!("take over the screen")
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the pause, acknowledgement and Run messages must record: {messages:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    voice.close().await;
    shutdown_worker_voice(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_qwen_injected_context_announcement_rejects_delegation() {
    let mut fixture = worker_voice_fixture(true).await;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Run finished."]);
    let (chat_arrived, chat_release) = fixture.upstream.hold_reply_after(0);
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "take over the screen",
            Some(dialog_tool(
                "tool_pause",
                "call_pause",
                "pause_or_stop_work",
                json!({"action": "pause_screen"}),
            )),
        )],
        vec![
            dialog_message("out_ack", "You have control now.", 60),
            dialog_tool_call("tool_injected", "call_injected", "check the tests"),
        ],
    );
    let (mut voice, _) = open_native_qwen_voice(&fixture.running, &fixture.token, chat).await;
    native_injected_run_finished(
        &mut fixture.socket,
        &mut voice,
        chat,
        chat_arrived,
        chat_release,
    )
    .await;

    wait_until(|| fixture.upstream.dialog_tool_outputs().len() >= 2).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    assert_eq!(outputs.len(), 2, "{outputs:?}");
    let rejected: Value =
        serde_json::from_str(outputs[1]["output"].as_str().expect("the tool output")).unwrap();
    assert_eq!(
        rejected,
        json!({"status": "rejected", "reason": "tools_disabled_for_context_announcement"}),
        "{rejected}"
    );
    assert_no_frame(&mut voice, "screen_control").await;

    // The listener still holds the screen: their own release succeeds.
    voice.send(json!({"type": "release_screen_control"})).await;
    let deadline = wait_deadline();
    loop {
        let frame = tokio::time::timeout_at(deadline, voice.next())
            .await
            .expect("the release answer");
        if frame.kind() == "screen_control" {
            assert_eq!(
                frame.text()["controlled"],
                json!(false),
                "{:?}",
                frame.text()
            );
            break;
        }
    }

    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut fixture.socket, chat).await;
        if texts_of(&messages).len() == 4 {
            assert_eq!(
                texts_of(&messages),
                vec![
                    "do work",
                    "take over the screen",
                    "You have control now.",
                    "Run finished."
                ],
                "the rejected delegation writes no Message or Run: {messages:?}"
            );
            assert_eq!(user_messages(&messages).len(), 2, "{messages:?}");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the pause, acknowledgement and Run messages must record: {messages:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Only the external Run's two Messages exist; a delegation from the
    // injected response would have written a third User Message and Run.
    let messages = chat_messages(&mut fixture.socket, chat).await;
    let runs: std::collections::BTreeSet<String> = messages
        .iter()
        .filter_map(|message| message["run"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(runs.len(), 1, "only the external Run exists: {messages:?}");

    voice.close().await;
    shutdown_worker_voice(fixture).await;
}

/// Opens one local native conversation that pauses the screen through its
/// `pause_or_stop_work` tool, returning the control frames it announced.
async fn native_paused_screen(
    running: &Running,
    local: &mut LocalBot,
    upstream: &FakeUpstream,
) -> (Voice, Id) {
    upstream.script_dialog(
        vec![dialog_turn(
            100,
            "take over the screen",
            Some(dialog_tool(
                "tool_pause",
                "call_pause",
                "pause_or_stop_work",
                json!({"action": "pause_screen"}),
            )),
        )],
        vec![dialog_message("out_ack", "You have control now.", 40)],
    );
    let owner = neha_space::test_support::server::authenticated(running, &local.token)
        .await
        .account
        .id;
    let (mut voice, _) = open_native_voice(running, &local.token, local.chat).await;
    voice.send_pcm(pcm(200)).await;
    let (control, _) = voice.until("screen_control").await;
    assert_eq!(control["controlled"], json!(true), "{control}");
    assert_eq!(control["open_screen"], json!(true), "{control}");
    voice.until("done").await;
    assert!(
        running
            .test_fields()
            .screens
            .holds(local.computer, local.bot, owner),
        "the pause tool holds the live control"
    );
    (voice, owner)
}

#[tokio::test(flavor = "multi_thread")]
async fn native_pause_screen_survives_flag_off_switch_to_cascade_and_releases() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = native_screen_local_fixture(&running, vec![text("unused")]).await;
    let (mut voice, owner) = native_paused_screen(&running, &mut local, &upstream).await;

    set_voice_live_talker(&mut local.socket, Some(false)).await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    let (control, _) = voice.until("screen_control").await;
    assert_eq!(control["controlled"], json!(true), "{control}");
    assert_eq!(control["open_screen"], json!(false), "{control}");
    assert!(
        running
            .test_fields()
            .screens
            .holds(local.computer, local.bot, owner),
        "the engine switch keeps the paused control"
    );
    assert!(
        running
            .test_fields()
            .screens
            .grace_deadline(local.computer, local.bot)
            .is_none(),
        "the engine switch must not close the voice control session into grace"
    );

    voice.send(json!({"type": "release_screen_control"})).await;
    let (released, _) = voice.until("screen_control").await;
    assert_eq!(released["controlled"], json!(false), "{released}");
    assert!(
        !running
            .test_fields()
            .screens
            .holds(local.computer, local.bot, owner),
        "the Cascade release gives the screen back"
    );

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn native_pause_screen_survives_push_to_talk_switch_and_closes_with_the_session() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = native_screen_local_fixture(&running, vec![text("unused")]).await;
    let (mut voice, owner) = native_paused_screen(&running, &mut local, &upstream).await;

    voice
        .send(json!({"type": "mode", "mode": "push_to_talk"}))
        .await;
    let (changed, _) = voice.until("engine_changed").await;
    assert_eq!(changed["engine"], json!("cascade"), "{changed}");
    let (control, _) = voice.until("screen_control").await;
    assert_eq!(control["controlled"], json!(true), "{control}");
    assert_eq!(control["open_screen"], json!(false), "{control}");
    assert!(
        running
            .test_fields()
            .screens
            .grace_deadline(local.computer, local.bot)
            .is_none(),
        "a push-to-talk switch keeps the voice control session live"
    );

    // Only closing the whole voice conversation ends the internal session:
    // control then waits out its reconnect grace.
    voice.close().await;
    wait_until(|| {
        running
            .test_fields()
            .screens
            .grace_deadline(local.computer, local.bot)
            .is_some()
    })
    .await;
    assert!(
        running
            .test_fields()
            .screens
            .holds(local.computer, local.bot, owner),
        "the closed session leaves the screen in its reconnect grace"
    );

    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn shared_local_takeover_by_another_bot_reaches_the_listening_voice_and_releases() {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = native_screen_local_fixture(&running, vec![text("unused")]).await;
    let owner = neha_space::test_support::server::authenticated(&running, &local.token)
        .await
        .account
        .id;
    let created = command(
        &mut local.socket,
        Id::new(),
        add_bot("Second", Some(local.computer)),
    )
    .await;
    let bot_b: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat_b: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    upstream.script_dialog(
        vec![dialog_turn(
            100,
            "take over the screen",
            Some(dialog_tool(
                "tool_pause",
                "call_pause",
                "pause_or_stop_work",
                json!({"action": "pause_screen"}),
            )),
        )],
        vec![dialog_message("out_ack", "You have control now.", 40)],
    );

    // Bot A listens on Cascade; Bot B pauses the shared Local Computer through
    // its own native conversation.
    let (mut voice_a, _) = open_voice(&running, &local.token, local.chat).await;
    let (mut voice_b, _) = open_native_voice(&running, &local.token, chat_b).await;
    voice_b.send_pcm(pcm(200)).await;
    let (control_b, _) = voice_b.until("screen_control").await;
    assert_eq!(control_b["controlled"], json!(true), "{control_b}");
    assert_eq!(control_b["open_screen"], json!(true), "{control_b}");
    assert!(
        running
            .test_fields()
            .screens
            .holds(local.computer, bot_b, owner),
        "Bot B holds the shared Local Computer's screen"
    );

    // Bot A sees the same account control on its Home Computer.
    let (control_a, _) = voice_a.until("screen_control").await;
    assert_eq!(control_a["controlled"], json!(true), "{control_a}");
    assert_eq!(control_a["open_screen"], json!(false), "{control_a}");

    // Bot A's voice release gives back the control Bot B took over.
    voice_a
        .send(json!({"type": "release_screen_control"}))
        .await;
    let (released_a, _) = voice_a.until("screen_control").await;
    assert_eq!(released_a["controlled"], json!(false), "{released_a}");
    wait_until(|| {
        !running
            .test_fields()
            .screens
            .holds(local.computer, bot_b, owner)
    })
    .await;
    assert!(
        !running
            .test_fields()
            .screens
            .controlled(local.computer, bot_b),
        "the shared Computer's control is released"
    );

    voice_a.close().await;
    voice_b.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn deepgram_streaming_stt_serves_a_session_without_http() {
    // Both streaming-only Deepgram dialects work through the session path
    // like OpenAI/Qwen: no WAV transcription is posted, and the config lists
    // them for dictation. Each dialect needs its own fake upstream URL, so
    // run them one after another with the matching STT Model selected.
    for (model, transcript, mode) in [
        ("nova-3", "deepgram nova session words", "push_to_talk"),
        (
            "flux-general-en",
            "deepgram flux session words",
            "push_to_talk",
        ),
    ] {
        let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
        add_speech_models_priced(
            &mut fixture.socket,
            &fixture.upstream.base_url,
            &[model],
            speech_pricing(),
            false,
        )
        .await;
        fixture
            .upstream
            .set_reply(&["A Deepgram reply that is spoken."]);
        let config = voice_config(&fixture.running, &fixture.token).await;
        let (stt_provider, stt_model) = option_ids(&config["models"], model);
        let query = format!(
            "chat={}&stt_provider={stt_provider}&stt_model={stt_model}&mode={mode}",
            fixture.chat
        );
        let (mut voice, ready) = open_voice_query(&fixture.running, &fixture.token, &query).await;
        assert_eq!(ready["stt"], json!(model));
        assert_eq!(ready["streaming_stt"], json!(true), "{ready}");
        assert_eq!(ready["mode"], json!("push_to_talk"), "{ready}");

        voice
            .send(json!({ "type": "start", "mode": "push_to_talk" }))
            .await;
        voice.send_pcm(pcm(20)).await;
        let (partial, _) = voice.until("partial_transcript").await;
        assert!(
            partial["text"]
                .as_str()
                .unwrap_or_default()
                .contains("deepgram")
        );
        voice.send_pcm(pcm(580)).await;
        voice.send(json!({ "type": "stop" })).await;
        let (transcript_frame, _) = voice.until("final_transcript").await;
        assert_eq!(transcript_frame["text"], json!(transcript), "{model}");
        voice.until("done").await;
        assert_eq!(
            fixture.upstream.stt_requests(),
            0,
            "{model} never posts WAV to the HTTP transcription endpoint"
        );
        voice.close().await;
        shutdown(fixture).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn deepgram_streaming_stt_uses_server_vad_in_hands_free_session() {
    // Hands-free opens a persistent session with server VAD (the adapter's
    // query carries the VAD settings); no client start/stop/commit is sent.
    for (model, transcript) in [
        ("nova-3", "deepgram nova vad words"),
        ("flux-general-en", "deepgram flux vad words"),
    ] {
        let mut fixture = fixture(&["whisper-1"], &["tts-1"]).await;
        add_speech_models_priced(
            &mut fixture.socket,
            &fixture.upstream.base_url,
            &[model],
            speech_pricing(),
            false,
        )
        .await;
        fixture
            .upstream
            .set_reply(&["A Deepgram hands-free reply."]);
        let config = voice_config(&fixture.running, &fixture.token).await;
        let (stt_provider, stt_model) = option_ids(&config["models"], model);
        let query = format!(
            "chat={}&stt_provider={stt_provider}&stt_model={stt_model}&mode=hands_free",
            fixture.chat
        );
        let (mut voice, ready) = open_voice_query(&fixture.running, &fixture.token, &query).await;
        assert_eq!(ready["stt"], json!(model));
        assert_eq!(ready["streaming_stt"], json!(true), "{ready}");
        assert_eq!(ready["server_vad"], json!(true), "{ready}");

        // Raw PCM without a client start enters the continuous session.
        voice.send_pcm(pcm(600)).await;
        let (transcript_frame, _) = voice.until("final_transcript").await;
        assert_eq!(transcript_frame["text"], json!(transcript), "{model}");
        voice.until("done").await;
        assert_eq!(fixture.upstream.stt_requests(), 0, "{model}");
        voice.close().await;
        shutdown(fixture).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn native_barge_in_during_active_injected_response_rejects_in_flight_tool_call() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Run finished."]);
    let (chat_arrived, chat_release) = fixture.upstream.hold_reply_after(0);
    fixture.upstream.script_dialog(
        Vec::new(),
        vec![dialog_tool(
            "tool_injected",
            "call_injected",
            "delegate_to_bot",
            json!({"instruction": "do injected work"}),
        )],
    );
    fixture.upstream.dialog_cancel_emits_pending_tool();
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;
    let _ = send_chat_message(&mut fixture.socket, chat, "do work").await;
    let run = run_of_message(&mut fixture.socket, chat).await;
    tokio::time::timeout(Duration::from_secs(10), chat_arrived.notified())
        .await
        .expect("the Run reached its held reply");

    // Hold the injected conclusion right after response.created, then barge in
    // via the client barge_in frame while the tool call races response.cancel.
    let (paused_arrived, _paused_release) = fixture.upstream.pause_dialog_before_output();
    chat_release.notify_one();
    let shown = wait_run(&mut fixture.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    tokio::time::timeout(Duration::from_secs(10), paused_arrived.notified())
        .await
        .expect("the injected response reached its created pause");
    // Wait until Talker has actually processed `response.created` before
    // sending `barge_in` on the browser socket, avoiding a two-socket race
    // where `barge_in` arrives before `ResponseStarted`.
    wait_until(|| neha_space::test_support::server::native_responses_started(running) >= 1).await;

    voice.send(json!({"type": "barge_in"})).await;
    wait_until(|| !fixture.upstream.dialog_tool_outputs().is_empty()).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    let rejected: Value =
        serde_json::from_str(outputs[0]["output"].as_str().expect("the tool output")).unwrap();
    assert_eq!(
        rejected,
        json!({"status": "rejected", "reason": "stale_response"}),
        "barge_in must clear the active response and reject its racing tool call: {outputs:?}"
    );
    assert_eq!(
        fixture.upstream.dialog_response_creates(),
        1,
        "the rejected tool call must not request a follow-up response"
    );
    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(texts_of(&messages), vec!["do work", "Run finished."]);
    {
        let state = running.test_fields().state.read().unwrap();
        assert!(
            state.runs.values().all(|run| run.chat != chat),
            "no new Run may start from a barged injected tool call"
        );
    }

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_barge_in_rejects_late_output_started_and_tool_call_for_cancelled_injected_response()
{
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Run finished."]);
    let (chat_arrived, chat_release) = fixture.upstream.hold_reply_after(0);
    fixture.upstream.script_dialog(
        Vec::new(),
        vec![dialog_tool(
            "tool_injected",
            "call_injected",
            "delegate_to_bot",
            json!({"instruction": "do injected work"}),
        )],
    );
    fixture
        .upstream
        .dialog_cancel_emits_output_and_pending_tool();
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;
    let _ = send_chat_message(&mut fixture.socket, chat, "do work").await;
    let run = run_of_message(&mut fixture.socket, chat).await;
    tokio::time::timeout(Duration::from_secs(10), chat_arrived.notified())
        .await
        .expect("the Run reached its held reply");

    // Hold the injected conclusion right after response.created, then barge in
    // while an in-flight OutputStarted + ToolCall for the cancelled resp_0
    // arrives before response.done.
    let (paused_arrived, _paused_release) = fixture.upstream.pause_dialog_before_output();
    chat_release.notify_one();
    let shown = wait_run(&mut fixture.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    tokio::time::timeout(Duration::from_secs(10), paused_arrived.notified())
        .await
        .expect("the injected response reached its created pause");
    // Wait until Talker has actually processed `response.created` before
    // sending `barge_in` on the browser socket, avoiding a two-socket race
    // where `barge_in` arrives before `ResponseStarted`.
    wait_until(|| neha_space::test_support::server::native_responses_started(running) >= 1).await;

    voice.send(json!({"type": "barge_in"})).await;
    wait_until(|| !fixture.upstream.dialog_tool_outputs().is_empty()).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    let rejected: Value =
        serde_json::from_str(outputs[0]["output"].as_str().expect("the tool output")).unwrap();
    assert_eq!(
        rejected,
        json!({"status": "rejected", "reason": "stale_response"}),
        "late OutputStarted must not resurrect a cancelled injected response: {outputs:?}"
    );
    assert_eq!(
        fixture.upstream.dialog_response_creates(),
        1,
        "the rejected tool call must not request a follow-up response"
    );
    let messages = chat_messages(&mut fixture.socket, chat).await;
    assert_eq!(texts_of(&messages), vec!["do work", "Run finished."]);
    {
        let state = running.test_fields().state.read().unwrap();
        assert!(
            state.runs.values().all(|run| run.chat != chat),
            "no new Run may start from a resurrected cancelled injected response"
        );
    }

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_barge_in_before_injected_response_created_cancels_rejects_and_keeps_normal_tools() {
    let mut fixture = native_fixture().await;
    let running = &fixture.running;
    let chat = fixture.chat;
    fixture.upstream.set_reply(&["Run finished."]);
    let (chat_arrived, chat_release) = fixture.upstream.hold_reply_after(0);
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "hello",
                Some(dialog_message("out_1", "Hi there.", 4_800)),
            ),
            dialog_turn(
                12_000,
                "check status",
                Some(dialog_tool(
                    "tool_user",
                    "call_user",
                    "delegate_to_bot",
                    json!({"instruction": "check status"}),
                )),
            ),
        ],
        vec![
            dialog_tool(
                "tool_injected",
                "call_injected",
                "delegate_to_bot",
                json!({"instruction": "do injected work"}),
            ),
            dialog_message("out_2", "Checking status.", 60),
        ],
    );
    fixture.upstream.dialog_cancel_emits_pending_tool();
    let (mut voice, _) = open_native_voice(running, &fixture.token, chat).await;

    // Complete Turn 1 and mark its output fully played.
    voice.send_pcm(pcm(200)).await;
    let (audio_end, _) = voice.until("audio_end").await;
    assert_eq!(audio_end["seq"], json!(1), "{audio_end}");
    voice.until("done").await;
    voice
        .send(json!({"type": "playback", "seq": 1, "played_ms": 100}))
        .await;
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;

    // Start a Run and pause the injected conclusion's response BEFORE
    // response.created arrives.
    let _ = send_chat_message(&mut fixture.socket, chat, "do work").await;
    let run: Id = {
        let messages = chat_messages(&mut fixture.socket, chat).await;
        let message = messages
            .iter()
            .find(|message| message["text"] == json!("do work"))
            .expect("the do work message");
        serde_json::from_value(message["run"].clone()).expect("the Message names its Run")
    };
    tokio::time::timeout(Duration::from_secs(10), chat_arrived.notified())
        .await
        .expect("the Run reached its held reply");
    let (paused_arrived, _paused_release) = fixture.upstream.pause_dialog_before_created();
    chat_release.notify_one();
    let shown = wait_run(&mut fixture.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    tokio::time::timeout(Duration::from_secs(10), paused_arrived.notified())
        .await
        .expect("the injected response.create reached the pre-created pause");

    // Barge in before response.created arrives: cancel must still be sent, and
    // the racing response.created + tool call must be rejected as injected.
    voice.send(json!({"type": "barge_in"})).await;
    wait_until(|| !fixture.upstream.dialog_tool_outputs().is_empty()).await;
    assert!(
        fixture.upstream.dialog_cancels() >= 1,
        "barge_in before response.created must cancel the in-flight injection"
    );
    let outputs = fixture.upstream.dialog_tool_outputs();
    let rejected: Value =
        serde_json::from_str(outputs[0]["output"].as_str().expect("the tool output")).unwrap();
    assert_eq!(
        rejected,
        json!({"status": "rejected", "reason": "tools_disabled_for_context_announcement"}),
        "the adapter's tools_disabled correlation must reject the racing injected tool call: {outputs:?}"
    );

    // A subsequent normal user turn still runs tools cleanly.
    fixture.upstream.set_reply(&["All clear."]);
    voice.send_pcm(pcm(200)).await;
    wait_until(|| fixture.upstream.dialog_tool_outputs().len() >= 2).await;
    let outputs = fixture.upstream.dialog_tool_outputs();
    let delegated: Value =
        serde_json::from_str(outputs[1]["output"].as_str().expect("the tool output")).unwrap();
    assert_eq!(
        delegated["status"],
        json!("ok"),
        "normal user tools must keep working after the cancelled injection: {outputs:?}"
    );

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_delayed_pending_turn_transcript_answers_sole_question_without_clobbering_newer_turn()
 {
    let (directory, running, _invite) = running().await;
    let (mut local, upstream) = native_local_fixture(
        &running,
        vec![
            tool(
                "ask_user",
                json!({"text": "Which one?", "options": ["Alpha", "Beta"]}),
            ),
            text("Beta it is done."),
        ],
    )
    .await;
    upstream.defer_late_transcripts();
    upstream.script_dialog(
        vec![
            dialog_turn_late_transcript(100, "beta", Some(dialog_message("out_1", "Got it.", 60))),
            dialog_turn(
                12_000,
                "thanks",
                Some(dialog_message("out_2", "You are welcome.", 60)),
            ),
        ],
        vec![dialog_message("out_conclusion", "Beta it is done.", 60)],
    );
    let (mut voice, _) = open_native_voice(&running, &local.token, local.chat).await;
    let _started = send_chat_message(&mut local.socket, local.chat, "ask me").await;

    let (waiting, _) = voice.until("waiting").await;
    assert_eq!(waiting["kind"], json!("question"), "{waiting}");
    let (state, _) = voice.until("state").await;
    assert_eq!(state["state"], json!("waiting"));
    let run = run_of_message(&mut local.socket, local.chat).await;
    wait_until(|| !upstream.dialog_contexts().is_empty()).await;

    // Turn 1 speaks the answer while its transcript is delayed; its response
    // completes before Turn 2 starts, moving Turn 1 into pending_turns.
    voice.send_pcm(pcm(200)).await;
    voice.until("audio_end").await;
    voice
        .send(json!({"type": "playback", "seq": 1, "played_ms": 60}))
        .await;
    voice.send(json!({"type": "ping"})).await;
    voice.until("pong").await;

    // Turn 2's speech marker arrives first, then Turn 1's delayed "beta"
    // lands in InputTarget::Pending(0) and must decide the Question without
    // clobbering Turn 2 ("thanks") or recording Turn 1 as small talk.
    voice.send_pcm(pcm(200)).await;
    let (first, _) = voice.until("final_transcript").await;
    assert_eq!(first["text"], json!("beta"), "{first}");
    let (second, _) = voice.until("final_transcript").await;
    assert_eq!(second["text"], json!("thanks"), "{second}");

    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], json!("succeeded"), "{shown}");
    let questions = command(
        &mut local.socket,
        Id::new(),
        CommandCall::QuestionList {
            conversation: local.chat,
        },
    )
    .await;
    let decided = questions
        .as_array()
        .unwrap()
        .iter()
        .find(|question| question["run"] == json!(run))
        .expect("the question");
    assert_eq!(decided["decision"]["kind"], json!("answered"), "{decided}");
    assert_eq!(decided["decision"]["option"], json!(1), "{decided}");

    let deadline = wait_deadline();
    loop {
        let messages = chat_messages(&mut local.socket, local.chat).await;
        let texts = texts_of(&messages);
        if texts.contains(&"thanks")
            && texts.contains(&"You are welcome.")
            && texts.contains(&"Beta it is done.")
        {
            assert_eq!(
                texts.iter().filter(|&&text| text == "beta").count(),
                1,
                "the Question answer must not be duplicated as small talk: {messages:?}"
            );
            assert!(
                !texts.contains(&"Got it."),
                "the Question-answering pending turn must not record small talk: {messages:?}"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Turn 2 small talk and Run conclusion must both record: {messages:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    voice.close().await;
    shutdown_local(running, local).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn push_to_talk_live_only_stt_drop_after_early_final_fails_immediately() {
    let mut fixture = fixture(&["qwen3-asr-flash-realtime"], &["tts-1"]).await;
    fixture.upstream.set_realtime_early_finals(&["first half"]);
    fixture.upstream.fail_realtime_mid_utterance();
    let (mut voice, ready) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    assert_eq!(ready["stt"], json!("qwen3-asr-flash-realtime"));
    assert_eq!(ready["streaming_stt"], json!(true));

    // Hold push-to-talk without sending stop: the live-only Provider emits an
    // early Final segment and then drops with an error.
    voice
        .send(json!({"type": "start", "mode": "push_to_talk"}))
        .await;
    voice.send_pcm(pcm(600)).await;
    loop {
        let (partial, _) = voice.until("partial_transcript").await;
        if partial["text"] == json!("first half") {
            break;
        }
    }
    let (error, _) = voice.until("error").await;
    assert_eq!(
        error["code"],
        json!("stt_failed"),
        "a live-only STT drop during recording must fail immediately even after an early Final: {error}"
    );
    assert_eq!(error["utterance"], json!(true), "{error}");
    assert_eq!(fixture.upstream.stt_requests(), 0);
    let messages = chat_messages(&mut fixture.socket, fixture.chat).await;
    assert!(user_messages(&messages).is_empty(), "{messages:?}");

    // The session returned cleanly to listening: a fresh push-to-talk
    // utterance is admitted immediately without needing a stop for the
    // dropped utterance.
    fixture.upstream.clear_realtime_mid_failure();
    fixture.upstream.set_realtime_early_finals(&[]);
    {
        let mut realtime = fixture.upstream.state.realtime.lock().unwrap();
        realtime.partial = "second partial".to_owned();
        realtime.final_text = "second utterance".to_owned();
    }
    fixture.upstream.set_reply(&["Next reply works."]);
    voice
        .send(json!({"type": "start", "mode": "push_to_talk"}))
        .await;
    voice.send_pcm(pcm(600)).await;
    let (partial, _) = voice.until("partial_transcript").await;
    assert_eq!(partial["text"], json!("second partial"), "{partial}");
    voice.send(json!({"type": "stop"})).await;
    let (transcript, _) = voice.until("final_transcript").await;
    assert_eq!(
        transcript["text"],
        json!("second utterance"),
        "{transcript}"
    );
    voice.until("done").await;

    voice.close().await;
    shutdown(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_second_inspect_abort_while_first_armed_bills_one_screenshot() {
    let (mut fixture, clock) = image_worker_voice_fixture_with_clock().await;
    let chat = fixture.chat;
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "first look",
                Some(dialog_tool(
                    "tool_1",
                    "call_1",
                    "inspect_screen",
                    json!({"question": "What is shown?"}),
                )),
            ),
            dialog_turn(
                12_000,
                "second look",
                Some(dialog_tool(
                    "tool_2",
                    "call_2",
                    "inspect_screen",
                    json!({"question": "What changed?"}),
                )),
            ),
        ],
        vec![
            dialog_message("item_1", "First picture.", 100),
            dialog_message("item_2", "Second picture.", 100),
        ],
    );
    let (mut voice, ready) = open_native_voice(&fixture.running, &fixture.token, chat).await;
    assert_eq!(ready["engine"], json!("native"), "{ready}");

    // Hold the follow-up response of call_1 (resp_1) before OutputDone so
    // screenshot #1 stays armed without settling its Usage.
    let (resp1_paused, _resp1_release) = fixture
        .upstream
        .pause_dialog_after(1, DialogPausePoint::OutputDone);
    voice.send_pcm(pcm(200)).await;
    let action = tokio::time::timeout(
        Duration::from_secs(10),
        answer_screen_picture(&mut fixture.device),
    )
    .await
    .expect("first inspection takes a screenshot");
    assert!(matches!(action, WireAction::Screen { .. }), "{action:?}");
    wait_until(|| image_context_count(&fixture.upstream) == 1).await;
    tokio::time::timeout(Duration::from_secs(10), resp1_paused.notified())
        .await
        .expect("resp_1 paused before OutputDone");
    voice.until("speaking").await;

    // Cancel resp_1 without Usage via barge_in so screenshot #1 stays armed
    // while Turn 2 starts cleanly.
    voice.send(json!({"type": "barge_in"})).await;
    wait_until(|| fixture.upstream.dialog_cancels() >= 1).await;
    voice.until("state").await;

    // Advance past the inspect cooldown, then start Turn 2's inspect_screen
    // while pausing resp_2 before ResponseDone so resp_1's armed allowance stays
    // unsettled while call_2 is in flight.
    clock.advance(Duration::from_secs(2));
    let (resp2_paused, _resp2_release) = fixture
        .upstream
        .pause_dialog_after(0, DialogPausePoint::ResponseDone);
    voice.send_pcm(pcm(200)).await;
    let action2 = match tokio::time::timeout(
        Duration::from_secs(10),
        next_host_frame(&mut fixture.device),
    )
    .await
    .expect("second inspection reached the worker")
    {
        HostFrame::Action { action, .. } => action,
        other => panic!("expected a screen action, got {other:?}"),
    };
    assert!(matches!(action2, WireAction::Screen { .. }), "{action2:?}");
    tokio::time::timeout(Duration::from_secs(10), resp2_paused.notified())
        .await
        .expect("resp_2 paused before ResponseDone");

    // Close while call_2 is still in flight: abort_inspect must release call_2's
    // unarmed precheck so exit bills only screenshot #1 (1 * 4096 image tokens).
    voice.close().await;
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    let last = speech.last().expect("the exit fallback row");
    assert!(
        last.usage.uncached_input >= 4_096 && last.usage.uncached_input < 8_192,
        "exit must bill exactly one armed screenshot, not the aborted precheck: {speech:?}"
    );
    assert!(
        last.cost_micro_usd >= 20_480 && last.cost_micro_usd < 40_960,
        "exit cost must reflect 1 * U image tokens, not 2 * U: {speech:?}"
    );
    shutdown_image_worker_voice(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn native_first_inspect_usage_preserves_second_in_flight_precheck() {
    let (mut fixture, clock) = image_worker_voice_fixture_with_clock().await;
    let chat = fixture.chat;
    fixture.upstream.script_dialog(
        vec![
            dialog_turn(
                100,
                "first look",
                Some(dialog_tool(
                    "tool_1",
                    "call_1",
                    "inspect_screen",
                    json!({"question": "What is shown?"}),
                )),
            ),
            dialog_turn(
                12_000,
                "second look",
                Some(dialog_tool(
                    "tool_2",
                    "call_2",
                    "inspect_screen",
                    json!({"question": "What changed?"}),
                )),
            ),
        ],
        vec![
            dialog_message("item_1", "First picture.", 100),
            dialog_message("item_2", "Second picture.", 100),
        ],
    );
    let (mut voice, ready) = open_native_voice(&fixture.running, &fixture.token, chat).await;
    assert_eq!(ready["engine"], json!("native"), "{ready}");

    // Hold call_1's follow-up (resp_1) before OutputDone so screenshot #1 stays
    // armed when Turn 2 interrupts it without Usage.
    let (resp1_paused, _resp1_release) = fixture
        .upstream
        .pause_dialog_after(1, DialogPausePoint::OutputDone);
    voice.send_pcm(pcm(200)).await;
    let action = tokio::time::timeout(
        Duration::from_secs(10),
        answer_screen_picture(&mut fixture.device),
    )
    .await
    .expect("first inspection takes a screenshot");
    assert!(matches!(action, WireAction::Screen { .. }), "{action:?}");
    wait_until(|| image_context_count(&fixture.upstream) == 1).await;
    tokio::time::timeout(Duration::from_secs(10), resp1_paused.notified())
        .await
        .expect("resp_1 paused before OutputDone");
    voice.until("speaking").await;

    // Cancel resp_1 without Usage via barge_in so screenshot #1 stays armed
    // while Turn 2 starts cleanly.
    voice.send(json!({"type": "barge_in"})).await;
    wait_until(|| fixture.upstream.dialog_cancels() >= 1).await;
    voice.until("state").await;

    // Advance past the inspect cooldown, then start Turn 2's inspect_screen.
    // resp_2 delivers Usage immediately while call_2 is still waiting on the
    // worker: that Usage settles screenshot #1's armed allowance and must NOT
    // wipe call_2's unarmed precheck.
    clock.advance(Duration::from_secs(2));
    let (resp3_paused, _resp3_release) = fixture
        .upstream
        .pause_dialog_after(1, DialogPausePoint::ResponseDone);
    voice.send_pcm(pcm(200)).await;
    let deadline = wait_deadline();
    loop {
        let rows = ledger_rows(&fixture.running, fixture.owner).await;
        let speech_count = rows
            .iter()
            .filter(|row| row.call_kind == UsageCallKind::Speech)
            .count();
        if speech_count >= 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "resp_2's Usage must settle while call_2 is in flight: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Now finish call_2's screenshot; its preserved unarmed allowance must arm
    // and be billed on exit when resp_3 closes before Usage.
    let action2 = tokio::time::timeout(
        Duration::from_secs(10),
        answer_screen_picture(&mut fixture.device),
    )
    .await
    .expect("second inspection takes a screenshot");
    assert!(matches!(action2, WireAction::Screen { .. }), "{action2:?}");
    wait_until(|| image_context_count(&fixture.upstream) == 2).await;
    tokio::time::timeout(Duration::from_secs(10), resp3_paused.notified())
        .await
        .expect("resp_3 paused before ResponseDone");

    voice.close().await;
    wait_until(|| fixture.upstream.dialog_closed_sessions() >= 1).await;
    let rows = ledger_rows(&fixture.running, fixture.owner).await;
    let speech: Vec<_> = rows
        .iter()
        .filter(|row| row.call_kind == UsageCallKind::Speech)
        .collect();
    let last = speech.last().expect("the exit fallback row");
    assert!(
        last.usage.uncached_input >= 4_096,
        "screenshot #2's preserved precheck must arm and bill on exit: {speech:?}"
    );
    assert!(
        last.cost_micro_usd >= 20_480,
        "screenshot #2's image cost must bill on exit: {speech:?}"
    );
    shutdown_image_worker_voice(fixture).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shared_hosted_computer_screen_control_isolates_sibling_bots() {
    let mut fixture = worker_voice_fixture(false).await;
    let owner = neha_space::test_support::server::authenticated(&fixture.running, &fixture.token)
        .await
        .account
        .id;
    let (bot_a, computer) = {
        let state = fixture.running.test_fields().state.read().unwrap();
        let chat_view = state.chats.get(&fixture.chat).unwrap();
        let bot_id = chat_view.bot;
        let computer_id = state.bots.get(&bot_id).unwrap().computer;
        assert_eq!(
            state.computers.get(&computer_id).unwrap().kind,
            "hosted",
            "fixture uses a Hosted computer"
        );
        (bot_id, computer_id)
    };
    let created = command(
        &mut fixture.socket,
        Id::new(),
        add_bot("HostedSibling", Some(computer)),
    )
    .await;
    let bot_b: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat_b: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    fixture.upstream.script_dialog(
        vec![dialog_turn(
            100,
            "take over the screen",
            Some(dialog_tool(
                "tool_pause",
                "call_pause",
                "pause_or_stop_work",
                json!({"action": "pause_screen"}),
            )),
        )],
        vec![dialog_message("out_ack", "You have control now.", 40)],
    );

    // Bot A listens on Cascade; Bot B pauses its own screen on the shared
    // Hosted computer. Because Hosted computers isolate screens per Bot, Bot A
    // must NOT receive screen_control or become locked.
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["whisper-1"],
        speech_pricing(),
        false,
    )
    .await;
    add_speech_models_priced(
        &mut fixture.socket,
        &fixture.upstream.base_url,
        &["tts-1"],
        speech_pricing(),
        true,
    )
    .await;
    let (mut voice_a, _) = open_voice(&fixture.running, &fixture.token, fixture.chat).await;
    let (mut voice_b, _) = open_native_voice(&fixture.running, &fixture.token, chat_b).await;
    voice_b.send_pcm(pcm(200)).await;
    let (control_b, _) = voice_b.until("screen_control").await;
    assert_eq!(control_b["controlled"], json!(true), "{control_b}");
    assert!(
        fixture
            .running
            .test_fields()
            .screens
            .holds(computer, bot_b, owner),
        "Bot B holds its own Hosted screen"
    );
    assert!(
        !fixture
            .running
            .test_fields()
            .screens
            .controlled(computer, bot_a),
        "Bot A's Hosted screen must remain unaffected"
    );

    // Ping Bot A and ensure no `screen_control` frame arrived before its Pong.
    voice_a.send(json!({"type": "ping"})).await;
    let (_pong, seen) = voice_a.until("pong").await;
    assert!(
        seen.iter().all(|frame| frame.kind() != "screen_control"),
        "sibling Bot A on a shared Hosted computer must not receive screen_control: {seen:?}"
    );

    voice_a.close().await;
    voice_b.close().await;
    shutdown_worker_voice(fixture).await;
}
