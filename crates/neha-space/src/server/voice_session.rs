//! Realtime voice conversation for one 1:1 Chat: `GET /api/voice/session`.
//!
//! The socket carries the listener's speech up as 16 kHz PCM and the Bot's
//! spoken reply down as 24 kHz PCM, with small JSON frames in between for
//! state. Speech-to-text runs over a realtime transcription session when the
//! Model offers one and falls back to one recording per utterance otherwise;
//! text-to-speech runs per sentence over CosyVoice's realtime socket or the
//! OpenAI-compatible speech endpoint. Every word the listener says becomes an
//! ordinary Message through `message_send`, and the spoken reply is the
//! ordinary Run reply: nothing here writes a second history, keeps audio, or
//! reads a transcript into a log.
//!
//! The socket has no command that answers an Approval, a Vault request, or a
//! takeover request: those reach the listener as a spoken brief only, and the
//! User answers on screen. A Question is the one wait a voice answer settles.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

use axum::extract::rejection::QueryRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use axum::extract::{Query, State, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::Response;
use futures_util::{SinkExt as _, StreamExt as _};
use neha::billing::{CallEstimate, ReservationGuard, UsageMeter as _};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::model::{SpeechRole, streaming_transcribe_kind, streaming_tts_kind};
use neha::record::{Event, EventKind, InFlightMode, QuestionDecision, RunOrigin, RunStatus};
use neha::surface::{CommandCall, MessageSend, MessageSendResult};
use neha::usage::Usage;
use neha_model_client::speech::default_cosyvoice_voice;
use neha_model_client::{
    CosyVoiceRequest, ModelError, RealtimeSttRequest, RealtimeSttSession, SpeechAudioFormat,
    SttDialect, SttEvent, SynthesizeRequest, TranscribeReply, TranscribeRequest, TtsEvent,
};
use neha_record::billing::RunUsageMeter;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::OwnedMutexGuard;
use tokio::sync::watch;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use super::sessions::revocation_ends;
use super::socket::stopping_close;
use super::voice::{
    TRANSCRIPTION, Target, choose_candidate, conversation_candidates, default_voice_for,
    http_transcription_target, resolve_target, strip_inline, usage_meter, voice_error,
};
use super::{AcceptedSocket, ApiError, Authed, SCREEN_WRITE_LIMIT, SpaceServer};
use crate::commands::Outcome;
use crate::commands::plane::{VoiceRegistration, VoiceSink};
use crate::identity::{Account, Session as Credential};

/// The largest frame the voice socket carries in either direction.
///
/// Audio travels in small chunks; a larger frame is refused before it
/// assembles, which bounds what one socket may make the Space buffer.
const MAX_SESSION_FRAME_BYTES: usize = 256 * 1024;

/// The largest single audio frame one utterance accepts.
const MAX_AUDIO_FRAME_BYTES: usize = 64 * 1024;

/// Bytes of 16 kHz 16-bit mono PCM per millisecond.
const PCM16_BYTES_PER_MS: usize = 32;

/// The longest one utterance: fifteen minutes.
const MAX_UTTERANCE_MS: u64 = 15 * 60 * 1000;

/// The longest one utterance in bytes of 16 kHz 16-bit mono PCM.
const MAX_UTTERANCE_BYTES: usize = MAX_UTTERANCE_MS as usize * PCM16_BYTES_PER_MS;

/// The shortest utterance worth a Provider's while: about 200 ms.
const MIN_UTTERANCE_BYTES: usize = 200 * PCM16_BYTES_PER_MS;

/// How long a committed realtime transcription may take to answer before the
/// utterance goes to the recording endpoint instead.
const FINAL_WAIT: Duration = Duration::from_secs(5);

/// How long a tool may run before the listener hears the Bot is still working.
const WORKING_AFTER: Duration = Duration::from_millis(1500);

/// A test's stand-in for [`WORKING_AFTER`], so a held action is announced
/// without a real wait.
#[cfg(any(test, feature = "test-support"))]
static WORKING_DELAY_FOR_TEST: StdMutex<Option<Duration>> = StdMutex::new(None);

/// How long a tool may run before it is announced.
fn working_delay() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(delay) = WORKING_DELAY_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .filter(|delay| *delay != Duration::ZERO)
    {
        return delay;
    }
    WORKING_AFTER
}

/// Shortens the wait before a running tool is announced, for a test that
/// holds an action open; `Duration::ZERO` restores the real wait.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn set_working_delay_for_test(delay: Duration) {
    *WORKING_DELAY_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(delay);
}

#[cfg(any(test, feature = "test-support"))]
static HOLD_RECORD_EVENTS_FOR_TEST: StdMutex<Option<Id>> = StdMutex::new(None);
#[cfg(any(test, feature = "test-support"))]
static HELD_RECORD_EVENTS_FOR_TEST: StdMutex<usize> = StdMutex::new(0);

/// Holds the Run record events of one Chat's conversation before they are
/// applied locally, so a test can put projected state ahead of the event
/// queue and exercise the decision-time synchronization. `None` releases.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn set_record_events_hold_for_test(chat: Option<Id>) {
    *HOLD_RECORD_EVENTS_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = chat;
    if chat.is_some() {
        *HELD_RECORD_EVENTS_FOR_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = 0;
    }
}

#[cfg(any(test, feature = "test-support"))]
fn record_events_held_for_test(chat: Id) -> bool {
    *HOLD_RECORD_EVENTS_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        == Some(chat)
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn held_record_events_for_test() -> usize {
    *HELD_RECORD_EVENTS_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The most sentences synthesized at once.
const MAX_SYNTHESIZING: usize = 3;

/// The most synthesized audio of sentences still waiting their turn.
const MAX_QUEUED_AUDIO_BYTES: usize = 1024 * 1024;

/// The most audio events the synthesizing tasks may queue ahead of the loop.
const AUDIO_CHANNEL_CAPACITY: usize = 64;

/// The most frames the writer queues ahead of the socket.
const OUT_CHANNEL_CAPACITY: usize = 64;

/// How often a quiet socket re-checks that its sign-in is still live.
const LIVENESS_INTERVAL: Duration = Duration::from_secs(30);

/// The close code of a socket that ended as the Space intended.
const NORMAL_CLOSE: u16 = 1000;

/// The playback sample rate every sentence is synthesized at.
const PLAYBACK_SAMPLE_RATE: u32 = 24_000;

/// The query of one voice session: the Chat the conversation is in.
#[derive(Debug, Deserialize)]
pub(super) struct SessionQuery {
    chat: Id,
}

/// One frame the client sends; `type` decides the rest.
#[derive(Debug, Deserialize)]
struct ClientFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    mode: Option<String>,
}

/// Serves one realtime voice conversation.
///
/// Before the upgrade the Space checks that the Chat is a 1:1 Chat the
/// signed-in Account holds with a Bot they may use, admits the write, and
/// takes the Chat's one session slot. The speech Models are resolved here
/// too, so a missing one is told on the socket rather than after a
/// microphone prompt.
pub(super) async fn session(
    Authed {
        account,
        session: credential,
    }: Authed,
    State(server): State<Arc<SpaceServer>>,
    query: Result<Query<SessionQuery>, QueryRejection>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let Query(query) = query
        .map_err(|_| ApiError::invalid_argument("the voice session needs the chat to talk in"))?;
    let chat = query.chat;
    {
        let context = server.command_context();
        crate::commands::feature_flags::require_flag(
            &context,
            neha::flags::FeatureFlag::VoiceRealtime,
            &account,
        )?;
        crate::commands::admit_write_gate(&context, account.id, true).await?;
    }
    let (bot, bot_name) = voice_chat(&server, account.id, chat)?;
    // One conversation per Account per Chat. The slot is held until the
    // socket's task ends, so a reconnect is refused until the old socket is
    // gone, and two pages never speak over one Bot.
    let slot = Arc::new(StdMutex::new(Some(
        server
            .voice_session_lock(account.id, chat)
            .try_lock_owned()
            .map_err(|_| {
                ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    ErrorCode::RateLimited,
                    "a voice conversation is already open in this Chat; close it first",
                )
            })?,
    )));
    let (stt, tts) = conversation_targets(&server, account.id).await?;
    tracing::info!(
        target: "neha::voice",
        event = "voice.session.open",
        chat_id = %chat,
        bot_id = %bot,
        account_id = %account.id,
        stt_model = stt.as_ref().map(|plan| plan.target.model_name.as_str()),
        tts_model = tts.as_ref().map(|plan| plan.target.model_name.as_str()),
        streaming_stt = stt.as_ref().is_some_and(|plan| plan.streaming),
        tts_wire = tts.as_ref().map(|plan| plan.wire.as_str()),
        "a voice conversation opened"
    );
    // Count the accepted socket before axum spawns its upgrade task, so a
    // stop waits for it even when the runtime has not polled it yet.
    let live_socket = Arc::new(AcceptedSocket::enter(Arc::clone(&server)));
    let failed_upgrade = Arc::clone(&live_socket);
    let failed_slot = Arc::clone(&slot);
    Ok(super::socket::limit_frames(ws, MAX_SESSION_FRAME_BYTES)
        .on_failed_upgrade(move |_error| {
            // The handler never ran; its count and slot end with the failed
            // upgrade.
            drop(failed_upgrade);
            drop(failed_slot);
        })
        .on_upgrade(move |socket| {
            let live_socket = Arc::clone(&live_socket);
            async move {
                // The upgrade callback runs in a new task; task-locals do
                // not cross the spawn, so this task enters its own command
                // root.
                crate::commands::command_root(serve(
                    server, socket, credential, account, chat, bot, bot_name, stt, tts, slot,
                ))
                .await;
                // The stop waits for this handler to end before it returns.
                drop(live_socket);
            }
        }))
}

/// Returns the Bot of one 1:1 Chat the Account holds, when the Chat is one.
///
/// Only the Chat's owner converses with its Bot: another Member's Chat, a
/// Group, a Board, or an unknown identifier all read as no such Chat.
fn voice_chat(server: &SpaceServer, account: Id, chat: Id) -> Result<(Id, String), ApiError> {
    let state = server
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let view = state
        .reads_chat(chat, account)
        .ok_or_else(|| ApiError::not_found("no such Chat"))?;
    let bot = state
        .can_use_bot(view.bot, account)
        .ok_or_else(|| ApiError::not_found("no such Chat"))?;
    Ok((bot.id, bot.name.clone()))
}

/// How a conversation synthesizes its sentences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TtsWire {
    /// A CosyVoice realtime session.
    Cosyvoice,
    /// The OpenAI-compatible speech endpoint, one request per sentence.
    Http,
}

impl TtsWire {
    /// The name the `ready` frame carries.
    fn as_str(self) -> &'static str {
        match self {
            Self::Cosyvoice => "cosyvoice",
            Self::Http => "http",
        }
    }
}

/// The speech-to-text Model a conversation transcribes with.
struct SttPlan {
    target: Target,
    /// Whether a realtime transcription session may feed it.
    streaming: bool,
    /// A separate HTTP-capable transcription Model for the fallback; `None`
    /// when the Space has only a live-only Model, so a failed realtime session
    /// must not post WAV audio to an endpoint that cannot serve it.
    fallback: Option<Target>,
}

/// The text-to-speech Model a conversation speaks with.
struct TtsPlan {
    target: Target,
    wire: TtsWire,
}

/// Resolves the conversation's speech Models: the automatic transcription
/// and synthesis candidates, or `None` when none is connected.
async fn conversation_targets(
    server: &SpaceServer,
    account: Id,
) -> Result<(Option<SttPlan>, Option<TtsPlan>), ApiError> {
    let (transcribe, synthesize) = conversation_candidates(server, account).await?;
    let stt = match choose_candidate(transcribe, None, "") {
        Ok(candidate) => {
            let target = resolve_target(server, &candidate, SpeechRole::Transcribe).await?;
            let streaming = candidate.streams_transcription();
            // A live-only Model cannot serve the WAV endpoint, so only a
            // separate HTTP-capable candidate (or another Model) may be its
            // fallback; otherwise the conversation reports there is none.
            let fallback = if !streaming {
                None
            } else if candidate.live_only_transcription() {
                http_transcription_target(server, account).await?
            } else {
                Some(target.clone())
            };
            Some(SttPlan {
                target,
                streaming,
                fallback,
            })
        }
        Err(error) if error.code() == ErrorCode::InvalidArgument => None,
        Err(error) => return Err(error),
    };
    let tts = match choose_candidate(synthesize, None, "") {
        Ok(candidate) => {
            let target = resolve_target(server, &candidate, SpeechRole::Synthesize).await?;
            Some(TtsPlan {
                wire: match streaming_tts_kind(&target.model_name) {
                    Some(_) => TtsWire::Cosyvoice,
                    None => TtsWire::Http,
                },
                target,
            })
        }
        Err(error) if error.code() == ErrorCode::InvalidArgument => None,
        Err(error) => return Err(error),
    };
    Ok((stt, tts))
}

/// The slot one conversation holds on its Chat; it leaves when this drops.
type SessionSlot = OwnedMutexGuard<()>;

/// What the loop reads from the tasks it started.
enum LoopEvent {
    /// A text delta of one Run's reply, or a restart of its Provider attempt.
    Reply(ReplyEvent),
    /// An event of the realtime transcription session, tagged with the
    /// generation whose session emitted it.
    Stt { generation: u64, event: SttEvent },
    /// The recording endpoint's answer for the generation that asked.
    Transcribed {
        generation: u64,
        milliseconds: u64,
        result: Result<TranscribeReply, ModelError>,
    },
    /// The realtime transcription handshake's answer for that generation.
    SttOpened {
        generation: u64,
        result: Result<RealtimeSttSession, ModelError>,
    },
}

/// What the Model adapter of one Run step reports to the conversation.
enum ReplyEvent {
    /// One non-empty text delta.
    Delta(Id, String),
    /// The Provider attempt restarted; the text it streamed so far is void.
    Restart(Id),
}

/// What one synthesizing task reports about its sentence.
enum AudioEvent {
    /// Audio bytes of a sentence, in the order the Provider sent them.
    Chunk {
        epoch: u64,
        seq: u32,
        bytes: Vec<u8>,
    },
    /// The sentence's synthesis ended.
    Done {
        epoch: u64,
        seq: u32,
        result: Result<(), TtsFailure>,
    },
}

/// Why one sentence was not, or no longer is, spoken.
#[derive(Debug)]
enum TtsFailure {
    /// A Space or Deployment quota refused the synthesis.
    Quota(String),
    /// The Provider refused or failed.
    Upstream(ModelError),
    /// The audio stream broke mid-sentence.
    Stream,
    /// A barge-in or a restart superseded the sentence.
    Superseded,
}

impl TtsFailure {
    /// The stable error code and message the listener's client reads, when
    /// the failure is one to tell.
    fn frame(&self) -> Option<(&'static str, String)> {
        match self {
            Self::Quota(detail) => Some(("quota", detail.clone())),
            Self::Upstream(ModelError::RateLimited { .. }) => Some((
                "rate_limited",
                "the speech synthesis Provider is busy; try again shortly".to_owned(),
            )),
            Self::Upstream(ModelError::Unauthorized { .. }) => Some((
                "tts_failed",
                "the speech synthesis Provider rejected its credential; check the Provider in \
                 Models settings"
                    .to_owned(),
            )),
            Self::Upstream(_) | Self::Stream => Some((
                "tts_failed",
                "the speech synthesis Provider did not answer; try again".to_owned(),
            )),
            Self::Superseded => None,
        }
    }

    /// The error-category name a log line carries.
    fn kind(&self) -> &'static str {
        match self {
            Self::Quota(_) => "quota",
            Self::Upstream(ModelError::RateLimited { .. }) => "rate_limited",
            Self::Upstream(ModelError::Unauthorized { .. }) => "unauthorized",
            Self::Upstream(_) => "upstream",
            Self::Stream => "stream",
            Self::Superseded => "superseded",
        }
    }
}

/// One conversation's live state, owned by its socket loop.
struct Conversation {
    server: Arc<SpaceServer>,
    account: Account,
    credential: Credential,
    chat: Id,
    bot: Id,
    bot_name: String,
    stt: Option<SttPlan>,
    tts: Option<TtsPlan>,
    /// The mode the client asked for; it drives the client's own gate.
    mode: &'static str,
    /// The session slot and sink registration, dropped with the conversation.
    _slot: SessionSlot,
    _registration: VoiceRegistration,
    /// The writer's queue; an error ends the loop.
    out: mpsc::Sender<Message>,
    /// The last state sent, so an unchanged state is not repeated.
    state: Option<&'static str>,
    /// The channel the Model adapter and the transcription session report
    /// through; a text delta may never wait, so it is unbounded.
    events: mpsc::UnboundedSender<LoopEvent>,
    /// Audio chunks wait behind this bound, so a slow reader slows the
    /// Providers instead of growing the queue.
    audio: mpsc::Sender<AudioEvent>,
    /// Bumped by every barge-in; a task of an older epoch stops and its late
    /// reports are dropped.
    epoch: watch::Sender<u64>,
    /// The sentences being synthesized.
    synthesizing: usize,
    /// The in-flight synthesis tasks by sequence number, aborted on a
    /// barge-in, a Provider restart, or conversation close.
    tts_tasks: HashMap<u32, AbortHandle>,
    /// Sentences whose synthesis task was aborted on a Provider restart;
    /// a Done that was already queued for one is ignored so it cannot free a
    /// slot a second time.
    aborted_tts: BTreeSet<u32>,
    /// Whether a realtime transcription attempt already failed in this
    /// conversation; the recording endpoint serves the rest of it.
    stt_fallback: bool,
    stt_session: Option<RealtimeSttSession>,
    /// The in-flight recording-endpoint transcription, aborted when the
    /// utterance is cancelled or the conversation closes.
    stt_task: Option<AbortHandle>,
    /// The in-flight realtime transcription handshake, so a stop, barge-in,
    /// or conversation close can cancel it instead of awaiting the socket.
    stt_open_task: Option<AbortHandle>,
    /// Whether the current utterance's original quota reservation was
    /// replaced when the conversation switched to its HTTP fallback target;
    /// the fallback must then admit its own meter before the WAV request.
    fallback_unreserved: bool,
    /// Invalidates a transcription result or handshake that belongs to an
    /// earlier utterance or a closed fallback attempt.
    stt_generation: u64,
    utterance: Utterance,
    /// Whether `stop` committed the utterance and the loop waits for its
    /// final text.
    finalizing: bool,
    splitter: SentenceSplitter,
    speech: Speech,
    /// The Runs of this Chat the conversation follows.
    runs: HashMap<Id, RunTrack>,
    /// The one Run whose text the conversation speaks. Other active Runs are
    /// still tracked for waits and barge-in, but their words cannot interleave
    /// with the reply the person is hearing.
    speak_run: Option<Id>,
    /// Completed replies of eligible Runs that were not the speaker when they
    /// finished; the scheduler replays them once their turn comes.
    retired_replies: VecDeque<(Id, String)>,
    /// One entry per Run waiting on the screen; resolving one never hides
    /// another, and any remaining wait keeps voice replies and barge-in
    /// fail-closed.
    waiting: WaitSet,
    /// How the followed Runs ended, told once the speech drains.
    run_outcome: Option<RunStatus>,
    /// Runs a barge-in asked to stop, stopped in order at the next turn.
    pending_stops: Vec<Id>,
    /// The tool whose action runs long enough to be announced.
    working_tool: Option<String>,
}

/// One thing the listener said, as it arrives.
struct Utterance {
    /// Whether the socket records; audio counts between `start` and `stop`.
    recording: bool,
    pcm: Vec<u8>,
    /// The realtime session's final text, when it gave one.
    final_text: Option<String>,
    /// The realtime session's measured audio length, when it reported one.
    final_ms: Option<u64>,
    /// The quota held while the audio is transcribed.
    reservation: Option<ReservationGuard>,
}

impl Utterance {
    fn new() -> Self {
        Self {
            recording: false,
            pcm: Vec::new(),
            final_text: None,
            final_ms: None,
            reservation: None,
        }
    }

    /// The audio length so far, in milliseconds.
    fn milliseconds(&self) -> u64 {
        (self.pcm.len() / PCM16_BYTES_PER_MS) as u64
    }

    /// Forgets the audio and its reservation.
    fn reset(&mut self) {
        self.recording = false;
        self.pcm = Vec::new();
        self.final_text = None;
        self.final_ms = None;
        self.reservation = None;
    }
}

/// What a followed Run is doing.
struct RunTrack {
    /// Its actions in flight.
    actions: u32,
    /// A quiet Watcher check: no speech, no working state, and a barge-in
    /// must not stop it.
    quiet: bool,
    /// Whether this Run may be the conversation's one spoken lane.
    eligible: bool,
    /// Completed text of an eligible Run that is not the current speaker; it
    /// is replayed through the splitter when its turn to speak comes.
    deferred_text: String,
}

impl RunTrack {
    fn new(quiet: bool, eligible: bool) -> Self {
        Self {
            actions: 0,
            quiet,
            eligible,
            deferred_text: String::new(),
        }
    }
}

impl Default for RunTrack {
    fn default() -> Self {
        Self::new(false, true)
    }
}

/// Whether a Run is the listening lane, rather than a quiet Watcher, a
/// Subagent, or another background handoff whose text is not the reply the
/// person asked to hear.
fn speak_eligible(quiet: bool, subagent: Option<Id>, origin: RunOrigin) -> bool {
    !quiet
        && subagent.is_none()
        && !matches!(
            origin,
            RunOrigin::Subagent | RunOrigin::SubagentDelivery | RunOrigin::ProcessEvent
        )
}

/// A wait the Bot asked the User for.
enum Waiting {
    /// An Approval waits on screen; voice never answers it.
    Approval { run: Id },
    /// A Question the listener may answer by voice.
    Question {
        run: Id,
        question: Id,
        options: Vec<String>,
    },
    /// A Vault request waits on screen; voice never answers it.
    Credential { run: Id },
    /// A takeover request waits on screen; voice never answers it.
    Takeover { run: Id },
}

impl Waiting {
    /// The kind the `waiting` frame names.
    fn kind(&self) -> &'static str {
        match self {
            Self::Approval { .. } => "approval",
            Self::Question { .. } => "question",
            Self::Credential { .. } => "credential",
            Self::Takeover { .. } => "takeover",
        }
    }
}

/// One screen wait, with the sentence the listener hears about it.
struct WaitEntry {
    waiting: Waiting,
    summary: String,
}

impl WaitEntry {
    /// The waiting frame the client renders for this wait.
    fn frame(&self) -> Value {
        json!({
            "type": "waiting",
            "kind": self.waiting.kind(),
            "summary": self.summary,
        })
    }
}

/// Every Run of the Chat currently waiting on the screen.
///
/// A Chat can have more than one active Run (a Subagent's Run carries the
/// same Chat), so each wait is keyed by its Run. Only resolving the exact Run
/// removes its entry; while any entry remains, voice replies and barge-in stay
/// fail-closed. Only a single Question may be answered by voice: with two
/// waits, or with any Approval/credential/takeover present, the transcript
/// resolves nothing.
#[derive(Default)]
struct WaitSet {
    entries: BTreeMap<Id, WaitEntry>,
}

impl WaitSet {
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Registers one Run's wait, replacing any older wait for that same Run.
    fn insert(&mut self, waiting: Waiting, summary: String) {
        self.entries
            .insert(waiting_run(&waiting), WaitEntry { waiting, summary });
    }

    /// Removes only the wait belonging to `run`.
    fn resolve(&mut self, run: Id) -> Option<WaitEntry> {
        self.entries.remove(&run)
    }

    /// The wait whose frame the client should show now, if any.
    fn latest(&self) -> Option<&WaitEntry> {
        self.entries.values().next_back()
    }

    /// Removes and returns the only wait when it is a Question the listener
    /// may answer; any other composition stays on screen and returns `None`.
    fn take_only_question(&mut self) -> Option<WaitEntry> {
        let only = (self.entries.len() == 1)
            .then(|| self.entries.values().next())
            .flatten()?;
        if matches!(only.waiting, Waiting::Question { .. }) {
            let run = waiting_run(&only.waiting);
            self.entries.remove(&run)
        } else {
            None
        }
    }
}

/// The Run a wait belongs to.
fn waiting_run(waiting: &Waiting) -> Id {
    match waiting {
        Waiting::Approval { run }
        | Waiting::Question { run, .. }
        | Waiting::Credential { run }
        | Waiting::Takeover { run } => *run,
    }
}

/// One sentence queued for speech.
struct Pending {
    text: String,
    /// The Run whose reply this sentence speaks; a Provider restart drops
    /// only that Run's unsent sentences.
    owner: Id,
    /// Whether a task started synthesizing it.
    started: bool,
    /// Audio the task sent before the sentence's turn came.
    chunks: VecDeque<Vec<u8>>,
    /// Whether the task reported the end of the synthesis.
    done: bool,
    failed: Option<TtsFailure>,
}

/// The sentence being sent.
struct Head {
    seq: u32,
    text: String,
    /// The Run whose reply this sentence speaks.
    owner: Id,
    /// Whether the client was told the sentence started; a sentence that
    /// produced no audio never is.
    announced: bool,
}

/// The sentences of one reply, spoken in order.
struct Speech {
    /// The next sentence's sequence number.
    next_seq: u32,
    /// The last sentence fully sent, or skipped.
    sent_upto: u32,
    /// Sentences not yet sent, by sequence number.
    waiting: BTreeMap<u32, Pending>,
    /// Sentences dropped before their turn; they are skipped, not spoken.
    dropped: BTreeSet<u32>,
    /// The sentence whose audio goes out as it arrives.
    head: Option<Head>,
    /// Bytes of audio held for sentences waiting their turn.
    buffered_bytes: usize,
}

impl Speech {
    fn new() -> Self {
        Self {
            next_seq: 1,
            sent_upto: 0,
            waiting: BTreeMap::new(),
            dropped: BTreeSet::new(),
            head: None,
            buffered_bytes: 0,
        }
    }

    /// Queues one sentence for speech and returns its sequence number.
    fn push(&mut self, text: String, owner: Id) -> u32 {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.waiting.insert(
            seq,
            Pending {
                text,
                owner,
                started: false,
                chunks: VecDeque::new(),
                done: false,
                failed: None,
            },
        );
        seq
    }

    /// The sentences to start synthesizing, oldest first.
    fn due(&self, slots: usize) -> impl Iterator<Item = (u32, String)> + '_ {
        self.waiting
            .iter()
            .filter(|(_, pending)| !pending.started)
            .take(slots)
            .map(|(seq, pending)| (*seq, pending.text.clone()))
    }

    /// Marks one sentence as being synthesized.
    fn start(&mut self, seq: u32) {
        if let Some(pending) = self.waiting.get_mut(&seq) {
            pending.started = true;
        }
    }

    /// Drops the restarting Run's sentences that are not being sent; its
    /// head keeps playing, and another Run's queued reply stays intact.
    ///
    /// Returns the dropped sequence numbers so their in-flight synthesis
    /// tasks can be aborted instead of finishing and billing after a restart.
    fn drop_unsent_for(&mut self, owner: Id) -> Vec<u32> {
        let head = self
            .head
            .as_ref()
            .filter(|head| head.owner == owner)
            .map(|head| head.seq);
        let unsent: Vec<u32> = self
            .waiting
            .iter()
            .filter(|(seq, pending)| pending.owner == owner && Some(**seq) != head)
            .map(|(seq, _)| *seq)
            .collect();
        for seq in &unsent {
            self.forget(*seq);
        }
        unsent
    }

    /// Removes one sentence and its buffered audio.
    fn forget(&mut self, seq: u32) {
        if let Some(pending) = self.waiting.remove(&seq) {
            self.buffered_bytes = self.buffered_bytes.saturating_sub(
                pending
                    .chunks
                    .iter()
                    .map(|chunk| chunk.len())
                    .sum::<usize>(),
            );
        }
        self.dropped.insert(seq);
    }

    /// Buffers audio of a sentence not being sent yet, dropping the oldest
    /// waiting sentence when the buffer is full.
    fn buffer(&mut self, seq: u32, bytes: Vec<u8>) {
        if let Some(pending) = self.waiting.get_mut(&seq) {
            self.buffered_bytes += bytes.len();
            pending.chunks.push_back(bytes);
        }
        while self.buffered_bytes > MAX_QUEUED_AUDIO_BYTES {
            // The oldest waiting sentence goes whole; the head stays.
            let head = self.head.as_ref().map(|head| head.seq);
            let Some(oldest) = self.waiting.keys().copied().find(|seq| Some(*seq) != head) else {
                break;
            };
            self.forget(oldest);
        }
    }

    /// Whether every queued sentence was sent or dropped.
    fn drained(&self) -> bool {
        self.head.is_none() && self.waiting.is_empty()
    }
}

/// Serves one conversation until either end closes the socket.
#[allow(clippy::too_many_arguments)]
async fn serve(
    server: Arc<SpaceServer>,
    socket: WebSocket,
    credential: Credential,
    account: Account,
    chat: Id,
    bot: Id,
    bot_name: String,
    stt: Option<SttPlan>,
    tts: Option<TtsPlan>,
    slot: Arc<StdMutex<Option<SessionSlot>>>,
) {
    let slot = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let Some(slot) = slot else {
        return;
    };
    let started = Instant::now();
    // A sign-in that ended between the request's authentication and this
    // point must still end the socket: state the session is live before
    // anything is said on it.
    if !server
        .session_is_live_with_source(account.id, &credential)
        .await
        .unwrap_or(false)
    {
        log_refused(&server, chat, bot, "unauthorized", started);
        return;
    }
    if server.is_closed() {
        log_refused(&server, chat, bot, "stopping", started);
        return;
    }
    let (mut sink, mut stream) = socket.split();
    let (out, mut pending) = mpsc::channel::<Message>(OUT_CHANNEL_CAPACITY);
    let close_server = Arc::clone(&server);
    // The loop learns when the writer has gone, so a client that keeps its
    // socket open without reading cannot pin the Chat's slot or a Provider
    // stream after the writer's bounded send gives up.
    let (writer_done, writer_done_rx) = oneshot::channel::<()>();
    let writer = tokio::spawn(async move {
        while let Some(frame) = pending.recv().await {
            // A listener that stopped reading ends the conversation rather
            // than holding the Chat's slot and a Provider stream open.
            match tokio::time::timeout(SCREEN_WRITE_LIMIT, sink.send(frame)).await {
                Ok(Ok(())) => {}
                _ => break,
            }
        }
        let _ = writer_done.send(());
        // A Space that closed for a drain ends the socket with the standard
        // 1012, so the browser reconnects silently to the new Owner.
        if close_server.is_closed() && close_server.pod_draining() {
            let _ = sink.send(stopping_close(true)).await;
        }
        // Answer a listener's close frame with the Space's own, so a client
        // that waits for the handshake knows the conversation ended.
        let _ = tokio::time::timeout(SCREEN_WRITE_LIMIT, sink.close()).await;
    });
    let (events, mut events_rx) = mpsc::unbounded_channel::<LoopEvent>();
    let (audio, mut audio_rx) = mpsc::channel::<AudioEvent>(AUDIO_CHANNEL_CAPACITY);
    let (epoch, _) = watch::channel(0_u64);
    // Subscribing first means a sign-in that ended before this point is
    // still caught, by the record rather than by the broadcast.
    let mut revocations = server.revocations.subscribe();
    let mut run_events = server.events.subscribe();
    let mut stopping = server.subscribe_stopping();
    let mut liveness = tokio::time::interval(LIVENESS_INTERVAL);
    liveness.tick().await;
    let reply_events = events.clone();
    let restart_events = events.clone();
    // The Chat's voice sink: every Run step in this Chat streams its text
    // here, and the registration leaves with the socket.
    let registration = server.plane.voice.register(
        chat,
        VoiceSink {
            delta: Box::new(move |run, text| {
                let _ =
                    reply_events.send(LoopEvent::Reply(ReplyEvent::Delta(run, text.to_owned())));
            }),
            restart: Box::new(move |run| {
                let _ = restart_events.send(LoopEvent::Reply(ReplyEvent::Restart(run)));
            }),
        },
    );
    let mut conversation = Conversation {
        server: Arc::clone(&server),
        account,
        credential,
        chat,
        bot,
        bot_name,
        stt,
        tts,
        mode: "hands_free",
        _slot: slot,
        _registration: registration,
        out: out.clone(),
        state: None,
        events: events.clone(),
        audio,
        epoch,
        synthesizing: 0,
        tts_tasks: HashMap::new(),
        aborted_tts: BTreeSet::new(),
        stt_fallback: false,
        stt_session: None,
        stt_task: None,
        stt_open_task: None,
        fallback_unreserved: false,
        stt_generation: 0,
        utterance: Utterance::new(),
        finalizing: false,
        splitter: SentenceSplitter::new(),
        speech: Speech::new(),
        runs: HashMap::new(),
        speak_run: None,
        retired_replies: VecDeque::new(),
        waiting: WaitSet::default(),
        run_outcome: None,
        pending_stops: Vec::new(),
        working_tool: None,
    };
    // A socket can open while the Chat already waits on an Approval,
    // Credential, takeover, or Question. Restore those exact Runs before the
    // client is told the session is ready; if the directory cannot be read,
    // refusing is safer than starting without the wait.
    let state_unavailable = !conversation.hydrate_record_state();
    // Re-check after subscribing to `server.events` so a `labs_set` disable
    // that landed between the HTTP upgrade check and subscription cannot slip
    // past and open a session.
    let feature_disabled = !conversation.voice_realtime_enabled();
    // The greeting names the Models, so the client can tell a streaming
    // setup from a turn-based one. A missing Model ends the socket here,
    // before any microphone prompt on the client.
    let missing = match (
        feature_disabled,
        state_unavailable,
        conversation.stt.is_none(),
        conversation.tts.is_none(),
    ) {
        (true, _, _, _) => Some((
            "feature_disabled",
            "This experimental feature is not enabled.",
        )),
        (false, true, _, _) => Some((
            "internal",
            "The conversation state is unavailable. Try again in a moment.",
        )),
        (false, false, true, _) => Some((
            "no_model",
            "No speech-to-text Model is connected yet. Add one in Settings → Models.",
        )),
        (false, false, false, true) => Some((
            "no_tts",
            "No speech synthesis Model is connected yet. Add one in Settings → Models.",
        )),
        (false, false, false, false) => None,
    };
    if let Some((code, message)) = missing {
        let close_reason = match code {
            "feature_disabled" => "this experimental feature is not enabled",
            "internal" => "the conversation state is unavailable",
            _ => "the voice conversation has no Model to use",
        };
        let _ = out.send(error_frame(code, message)).await;
        let _ = out
            .send(Message::Close(Some(CloseFrame {
                code: NORMAL_CLOSE,
                reason: close_reason.into(),
            })))
            .await;
        log_refused(&server, chat, bot, code, started);
    } else {
        let frame = text_frame(json!({
            "type": "ready",
            "stt": conversation.stt.as_ref().map(|plan| plan.target.model_name.as_str()),
            "tts": conversation.tts.as_ref().map(|plan| plan.target.model_name.as_str()),
            "streaming_stt": conversation.stt.as_ref().is_some_and(|plan| plan.streaming),
            "tts_wire": conversation.tts.as_ref().map(|plan| plan.wire.as_str()),
            "mode": conversation.mode,
        }));
        if out.send(frame).await.is_ok() {
            conversation.announce_hydrated_waits().await;
            run_loop(
                &mut conversation,
                &mut stream,
                &mut events_rx,
                &mut audio_rx,
                &mut revocations,
                &mut run_events,
                &mut stopping,
                &mut liveness,
                writer_done_rx,
            )
            .await;
        }
        tracing::info!(
            target: "neha::voice",
            event = "voice.session.close",
            chat_id = %chat,
            bot_id = %bot,
            elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "the voice conversation ended"
        );
    }
    // The conversation owns the slot and the sink; both leave before the
    // writer flushes its last frame.
    drop(conversation);
    drop(events);
    drop(out);
    let _ = writer.await;
}

/// The conversation loop: each turn is driven by whichever side spoke,
/// finished, or timed out first.
#[allow(clippy::too_many_arguments)]
async fn run_loop(
    conversation: &mut Conversation,
    stream: &mut futures_util::stream::SplitStream<WebSocket>,
    events_rx: &mut mpsc::UnboundedReceiver<LoopEvent>,
    audio_rx: &mut mpsc::Receiver<AudioEvent>,
    revocations: &mut tokio::sync::broadcast::Receiver<Id>,
    run_events: &mut tokio::sync::broadcast::Receiver<Event>,
    stopping: &mut tokio::sync::broadcast::Receiver<()>,
    liveness: &mut tokio::time::Interval,
    mut writer_done: oneshot::Receiver<()>,
) {
    let far_ahead = Duration::from_secs(3600);
    let mut working = Box::pin(tokio::time::sleep(far_ahead));
    let mut finalize = Box::pin(tokio::time::sleep(far_ahead));
    let (mut working_armed, mut finalize_armed) = (false, false);
    #[cfg(any(test, feature = "test-support"))]
    let mut held_record_events: VecDeque<Event> = VecDeque::new();
    loop {
        if conversation.server.is_closed() {
            break;
        }
        #[cfg(any(test, feature = "test-support"))]
        if !held_record_events.is_empty()
            && !record_events_held_for_test(conversation.chat)
            && let Some(event) = held_record_events.pop_front()
        {
            *HELD_RECORD_EVENTS_FOR_TEST
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = held_record_events.len();
            conversation.on_record_event(event).await;
            continue;
        }
        sync_timer(
            &mut working,
            &mut working_armed,
            conversation.working_tool.is_some(),
            working_delay(),
            far_ahead,
        );
        sync_timer(
            &mut finalize,
            &mut finalize_armed,
            conversation.finalizing,
            FINAL_WAIT,
            far_ahead,
        );
        tokio::select! {
            biased;
            _ = stopping.recv() => break,
            _ = &mut writer_done => break,
            revoked = revocations.recv() => {
                if revocation_ends(&conversation.server, conversation.account.id, &conversation.credential, revoked).await {
                    break;
                }
            }
            _ = liveness.tick() => {
                if !conversation.voice_realtime_enabled()
                    || !conversation
                        .server
                        .session_is_live_with_source(
                            conversation.account.id,
                            &conversation.credential,
                        )
                        .await
                        .unwrap_or(false)
                {
                    break;
                }
            }
            // The reply's text is read before the record's events, so the
            // last deltas of a step are queued before its Run can finish.
            event = events_rx.recv() => match event {
                Some(event) => conversation.on_loop_event(event).await,
                None => break,
            },
            event = audio_rx.recv() => match event {
                Some(event) => conversation.on_audio(event).await,
                None => break,
            },
            message = stream.next() => match message {
                Some(Ok(Message::Text(text))) => conversation.on_client_text(text.as_str()).await,
                Some(Ok(Message::Binary(bytes))) => conversation.on_client_audio(&bytes).await,
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(_)) => break,
                // Transport pings answer themselves; nothing else is read.
                Some(Ok(_)) => {}
            },
            event = run_events.recv() => match event {
                Ok(event) => {
                    if event.kind == EventKind::LabsFlagSet
                        && !conversation.voice_realtime_enabled()
                    {
                        break;
                    }
                    #[cfg(any(test, feature = "test-support"))]
                    if record_events_held_for_test(conversation.chat) {
                        held_record_events.push_back(event);
                        *HELD_RECORD_EVENTS_FOR_TEST
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            held_record_events.len();
                        continue;
                    }
                    conversation.on_record_event(event).await;
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    // A bounded 256-event bus can drop an ApprovalRequested,
                    // LabsFlagSet, or RunFinished while the loop is
                    // backpressured. Close if the experimental feature was
                    // turned off, or rebuild local bookkeeping from the
                    // projected state before another transcript is handled.
                    if !conversation.voice_realtime_enabled()
                        || !conversation.resync_record_state().await
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            },
            () = &mut working, if conversation.working_tool.is_some() => {
                conversation.on_working_timer().await;
            }
            () = &mut finalize, if conversation.finalizing => {
                conversation.on_finalize_deadline().await;
            }
        }
    }
}

/// Keeps one loop timer in step with the wait it measures.
fn sync_timer(
    timer: &mut Pin<Box<tokio::time::Sleep>>,
    armed: &mut bool,
    wanted: bool,
    delay: Duration,
    far_ahead: Duration,
) {
    if wanted && !*armed {
        timer.as_mut().reset(tokio::time::Instant::now() + delay);
        *armed = true;
    } else if !wanted && *armed {
        timer
            .as_mut()
            .reset(tokio::time::Instant::now() + far_ahead);
        *armed = false;
    }
}

/// Records a voice conversation the Space refused before it began.
fn log_refused(server: &SpaceServer, chat: Id, bot: Id, code: &str, started: Instant) {
    tracing::warn!(
        target: "neha::voice",
        event = "voice.session.refused",
        chat_id = %chat,
        bot_id = %bot,
        code,
        elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        stage = if server.is_closed() { "stopping" } else { "socket" },
        "a voice conversation was refused"
    );
}

/// Builds one JSON text frame.
fn text_frame(value: Value) -> Message {
    Message::Text(value.to_string().into())
}

/// Builds the frame that tells the conversation's state.
fn state_frame(state: &str, detail: Option<&str>) -> Message {
    let mut frame = serde_json::Map::new();
    frame.insert("type".to_owned(), json!("state"));
    frame.insert("state".to_owned(), json!(state));
    if let Some(detail) = detail {
        frame.insert("detail".to_owned(), json!(detail));
    }
    text_frame(Value::Object(frame))
}

/// Builds one error frame.
fn error_frame(code: &str, message: &str) -> Message {
    text_frame(json!({ "type": "error", "code": code, "message": message }))
}

/// Builds one audio frame: the sentence's sequence number, then its PCM.
fn audio_frame(seq: u32, bytes: Vec<u8>) -> Message {
    let mut frame = Vec::with_capacity(4 + bytes.len());
    frame.extend_from_slice(&seq.to_be_bytes());
    frame.extend_from_slice(&bytes);
    Message::Binary(frame.into())
}

/// Reads one identifier field of an event.
fn id_at(data: &Value, key: &str) -> Option<Id> {
    serde_json::from_value(data.get(key)?.clone()).ok()
}

/// Reads one text field of an event.
fn str_at(data: &Value, key: &str) -> Option<String> {
    data.get(key)?
        .as_str()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// Reads the Chat's active Runs and screen waits from the authoritative
/// directory state. A new or reconnected socket starts from this snapshot so
/// an exact Run identity, not a missing event, decides whether voice is
/// allowed to send words or answer a Question.
type ChatRecordState = (HashMap<Id, RunTrack>, Vec<(Waiting, String)>);

fn read_chat_state(server: &SpaceServer, chat: Id) -> Option<ChatRecordState> {
    let state = server.state.read().ok()?;
    let mut runs = HashMap::new();
    let mut waits = Vec::new();
    for run in state.chat_all_active_runs(chat) {
        runs.insert(
            run.id,
            RunTrack::new(
                run.quiet,
                speak_eligible(run.quiet, run.subagent, run.origin),
            ),
        );
        if run.approval.is_some() {
            waits.push((
                Waiting::Approval { run: run.id },
                "The Bot asks to allow an action.".to_owned(),
            ));
        } else if let Some(question) = run.question {
            let (summary, options) = state
                .question(question)
                .map(|view| {
                    (
                        view.input.text.clone(),
                        view.input.options.clone().unwrap_or_default(),
                    )
                })
                .unwrap_or_else(|| ("The Bot asks a question.".to_owned(), Vec::new()));
            waits.push((
                Waiting::Question {
                    run: run.id,
                    question,
                    options,
                },
                summary,
            ));
        } else if let Some(waiting) = &run.waiting {
            waits.push((
                Waiting::Takeover { run: run.id },
                waiting
                    .text
                    .clone()
                    .unwrap_or_else(|| "The Bot waits for the screen.".to_owned()),
            ));
        } else if run.status == RunStatus::Waiting && run.vault_request.is_some() {
            waits.push((
                Waiting::Credential { run: run.id },
                "The Bot needs a credential.".to_owned(),
            ));
        }
    }
    Some((runs, waits))
}

/// Wraps one recording of 16 kHz 16-bit mono PCM in a WAV container.
fn wav(pcm: &[u8]) -> Vec<u8> {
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

/// Returns whether the listener's words pick one of a Question's options,
/// ignoring case and whitespace.
fn matching_option(options: &[String], text: &str) -> Option<usize> {
    let normalize = |text: &str| {
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let said = normalize(text);
    options.iter().position(|option| normalize(option) == said)
}

impl Drop for Conversation {
    fn drop(&mut self) {
        if let Some(task) = self.stt_task.take() {
            task.abort();
        }
        if let Some(task) = self.stt_open_task.take() {
            task.abort();
        }
        for (_, task) in self.tts_tasks.drain() {
            task.abort();
        }
    }
}

impl Conversation {
    /// Sends one frame to the listener; false when the writer is gone.
    async fn send(&self, frame: Message) -> bool {
        self.out.send(frame).await.is_ok()
    }

    /// Tells the listener the conversation's state, when it changed.
    async fn set_state(&mut self, state: &'static str, detail: Option<String>) {
        if self.state == Some(state) && detail.is_none() {
            return;
        }
        self.force_state(state, detail).await;
    }

    /// Returns to listening unless a screen wait still holds the
    /// conversation, in which case the Dock keeps waiting.
    async fn settle_listening(&mut self) {
        if self.waiting.is_empty() {
            self.set_state("listening", None).await;
        } else {
            self.set_state("waiting", None).await;
        }
    }

    /// Acknowledges an utterance whose transcription produced no words. The
    /// client uses this to release its next-utterance gate even though there
    /// is no transcript to show or send.
    async fn acknowledge_empty_transcript(&mut self) {
        self.send(text_frame(json!({ "type": "transcript_empty" })))
            .await;
    }

    /// Restores the Chat's active Runs and screen waits before the socket
    /// says it is ready. A reconnect during an Approval, Vault request,
    /// takeover, or Question must not look like an empty Chat and send a new
    /// Message while the first Run still waits.
    fn hydrate_record_state(&mut self) -> bool {
        let Some((runs, waits)) = read_chat_state(&self.server, self.chat) else {
            return false;
        };
        self.runs = runs;
        self.speak_run = self.choose_speaker(None);
        self.waiting = WaitSet::default();
        for (waiting, summary) in waits {
            self.waiting.insert(waiting, summary);
        }
        true
    }

    /// Tells a reconnected client what was already waiting before the
    /// conversation opened. The frames follow `ready`, so the client has a
    /// session to attach them to.
    async fn announce_hydrated_waits(&mut self) {
        if self.waiting.is_empty() {
            return;
        }
        let frames: Vec<Value> = self
            .waiting
            .entries
            .values()
            .map(WaitEntry::frame)
            .collect();
        for frame in frames {
            self.send(text_frame(frame)).await;
        }
        self.force_state("waiting", None).await;
    }

    /// Returns whether the `voice_realtime` experimental feature is still
    /// enabled for this session's Account.
    fn voice_realtime_enabled(&self) -> bool {
        let context = self.server.command_context();
        crate::commands::feature_flags::evaluate_flag(
            &context,
            neha::flags::FeatureFlag::VoiceRealtime,
            &self.account,
        )
        .enabled
    }

    /// Rebuilds the safety state after the internal event bus dropped
    /// events. The projected state is authoritative: any active wait is
    /// restored before the next transcript can be sent, and an ended Run is
    /// retired so the conversation cannot hang on stale bookkeeping.
    async fn resync_record_state(&mut self) -> bool {
        let Some((runs, waits)) = read_chat_state(&self.server, self.chat) else {
            return false;
        };
        let had_wait = !self.waiting.is_empty();
        let previous_speaker = self.speak_run;
        let previous = std::mem::take(&mut self.runs);
        let previous_ids: Vec<Id> = previous.keys().copied().collect();
        let mut merged = runs;
        for (run, old) in previous {
            if let Some(current) = merged.get_mut(&run) {
                current.actions = old.actions;
                current.deferred_text = old.deferred_text;
            } else if old.eligible && !old.quiet && !old.deferred_text.is_empty() {
                self.retired_replies.push_back((run, old.deferred_text));
            }
        }
        self.runs = merged;
        self.speak_run = self.choose_speaker(previous_speaker);
        if let Some(owner) = previous_speaker.filter(|owner| Some(*owner) != self.speak_run) {
            // The speaker ended while the bus was lagging; finish the
            // sentence it had already streamed, then give the next Run a
            // fresh splitter.
            self.flush_sentences(owner);
            self.splitter.reset();
        }
        let ended = previous_ids.iter().any(|run| !self.runs.contains_key(run));
        let ended_speaker = previous_speaker.filter(|run| !self.runs.contains_key(run));
        let ended_outcome = match ended_speaker {
            Some(run) => self
                .terminal_run_status(run)
                .await
                .filter(|status| *status != RunStatus::Cancelled),
            None => None,
        };
        self.working_tool = None;
        self.waiting = WaitSet::default();
        for (waiting, summary) in waits {
            self.waiting.insert(waiting, summary);
        }
        self.promote_speaker();
        if !self.waiting.is_empty() {
            let frames: Vec<Value> = self
                .waiting
                .entries
                .values()
                .map(WaitEntry::frame)
                .collect();
            for frame in frames {
                self.send(text_frame(frame)).await;
            }
            self.force_state("waiting", None).await;
        } else if had_wait && self.state == Some("waiting") {
            if !self.runs_hold() {
                if self.run_outcome.is_none() {
                    self.run_outcome = ended_outcome;
                }
                if self.run_outcome.is_some() {
                    self.settle().await;
                } else {
                    self.set_state("listening", None).await;
                }
            } else {
                self.set_state("thinking", None).await;
            }
        }
        if ended && !self.runs_hold() && self.waiting.is_empty() {
            if self.run_outcome.is_none() {
                self.run_outcome = ended_outcome;
            }
            if self.run_outcome.is_some() {
                self.settle().await;
            } else {
                self.set_state("listening", None).await;
            }
        }
        true
    }

    /// Looks up a Run that left Hot state while the record-event bus was
    /// lagging, so its real terminal status is not replaced with a guessed
    /// success. Missing history is reported as unknown, never success.
    async fn terminal_run_status(&self, run: Id) -> Option<RunStatus> {
        let batch = self.server.store.runs_by_ids(vec![run]).await.ok()?;
        batch
            .runs
            .into_iter()
            .find(|snapshot| snapshot.run.id == run)
            .map(|snapshot| snapshot.run.status)
    }

    /// Keeps the current speaking Run when it is still active and eligible;
    /// otherwise starts with the first eligible one.
    fn choose_speaker(&self, preferred: Option<Id>) -> Option<Id> {
        if let Some(preferred) = preferred
            && self
                .runs
                .get(&preferred)
                .is_some_and(|track| track.eligible && !track.quiet)
        {
            return Some(preferred);
        }
        self.runs
            .iter()
            .find(|(_, track)| track.eligible && !track.quiet)
            .map(|(run, _)| *run)
    }

    /// Merges authoritative waits and active Runs into the local safety
    /// bookkeeping before a transcript or barge-in decision. The record event
    /// that reports a wait may still be queued behind this decision in the
    /// loop; the projected state is already current. Existing local waits are
    /// kept fail-closed and resolve through their own events.
    fn sync_safety_state(&mut self) -> Option<Vec<Value>> {
        let (runs, waits) = read_chat_state(&self.server, self.chat)?;
        let previous_speaker = self.speak_run;
        for (run, track) in runs {
            let entry = self
                .runs
                .entry(run)
                .or_insert_with(|| RunTrack::new(track.quiet, track.eligible));
            entry.quiet = track.quiet;
            entry.eligible = track.eligible;
        }
        let speaker_valid = self.speak_run.is_some_and(|run| {
            self.runs
                .get(&run)
                .is_some_and(|track| track.eligible && !track.quiet)
        });
        if !speaker_valid {
            self.speak_run = self.choose_speaker(None);
        }
        if let Some(owner) = previous_speaker.filter(|owner| Some(*owner) != self.speak_run) {
            self.flush_sentences(owner);
            self.splitter.reset();
        }
        let mut frames = Vec::new();
        for (waiting, summary) in waits {
            let key = waiting_run(&waiting);
            let is_new = !self.waiting.entries.contains_key(&key);
            self.waiting.insert(waiting, summary);
            if is_new && let Some(entry) = self.waiting.entries.get(&key) {
                frames.push(entry.frame());
            }
        }
        self.promote_speaker();
        Some(frames)
    }

    /// Whether any tracked Run still belongs to the conversation's visible
    /// lane. Quiet Watcher checks never hold the turn open.
    fn runs_hold(&self) -> bool {
        self.runs.values().any(|track| !track.quiet)
    }

    /// Gives the next eligible reply its turn on the shared sentence splitter.
    ///
    /// The current speaker keeps the lane while it is active and not waiting.
    /// When it waits on the screen, or finishes and leaves, its partial
    /// sentence is completed first. Replies that finished while another Run
    /// spoke are replayed in completion order, then an active Run's buffered
    /// text; nothing an eligible main-lane Run said is discarded.
    fn promote_speaker(&mut self) {
        if let Some(run) = self.speak_run {
            if self.runs.contains_key(&run) {
                if !self.waiting.entries.contains_key(&run) {
                    return;
                }
                // A run waiting on the screen cannot stream; complete what it
                // already said, then let another reply use the lane.
                self.flush_sentences(run);
                self.splitter.reset();
                self.speak_run = None;
            } else {
                self.speak_run = None;
            }
        }
        loop {
            if let Some((owner, text)) = self.retired_replies.pop_front() {
                if !text.trim().is_empty() {
                    self.splitter.reset();
                    let sentences = self.splitter.push(&text);
                    for sentence in sentences {
                        self.enqueue_sentence(sentence, owner);
                    }
                    if let Some(rest) = self.splitter.finish() {
                        self.enqueue_sentence(rest, owner);
                    }
                    self.splitter.reset();
                }
                continue;
            }
            let next = self
                .runs
                .iter()
                .find(|(_, track)| {
                    track.eligible && !track.quiet && !track.deferred_text.is_empty()
                })
                .map(|(run, _)| *run);
            let Some(next) = next else {
                break;
            };
            let text = self
                .runs
                .get_mut(&next)
                .map(|track| std::mem::take(&mut track.deferred_text))
                .unwrap_or_default();
            self.splitter.reset();
            let sentences = self.splitter.push(&text);
            for sentence in sentences {
                self.enqueue_sentence(sentence, next);
            }
            self.speak_run = Some(next);
            break;
        }
        self.pump();
    }

    /// Whether an eligible reply still waits in a per-Run buffer.
    fn pending_replies(&self) -> bool {
        !self.retired_replies.is_empty()
            || self
                .runs
                .values()
                .any(|track| track.eligible && !track.quiet && !track.deferred_text.is_empty())
    }

    /// Tells the listener the conversation's state even when it did not
    /// change, after a break the client must hear about.
    async fn force_state(&mut self, state: &'static str, detail: Option<String>) {
        self.state = Some(state);
        self.send(state_frame(state, detail.as_deref())).await;
    }

    /// Sends one error frame, logging only its category.
    async fn error(&self, code: &str, message: &str) {
        self.error_with_scope(code, message, false).await;
    }

    /// Reports an error that ends the current utterance's transcription; the
    /// client may release its next-utterance gate on it.
    async fn utterance_error(&self, code: &str, message: &str) {
        self.error_with_scope(code, message, true).await;
    }

    async fn error_with_scope(&self, code: &str, message: &str, utterance: bool) {
        tracing::warn!(
            target: "neha::voice",
            event = "voice.session.error",
            chat_id = %self.chat,
            bot_id = %self.bot,
            code,
            "the voice conversation reported an error"
        );
        if utterance {
            self.send(text_frame(json!({
                "type": "error",
                "code": code,
                "message": message,
                "utterance": true,
            })))
            .await;
        } else {
            self.send(error_frame(code, message)).await;
        }
    }

    /// Refuses a new `start` while the previous utterance's transcription is
    /// still pending. The client aborts only the local utterance it just
    /// opened; the original gate opens on its own final/error/empty frame.
    async fn refuse_start(&self, message: &str) {
        tracing::warn!(
            target: "neha::voice",
            event = "voice.session.error",
            chat_id = %self.chat,
            bot_id = %self.bot,
            code = "bad_request",
            "the voice conversation refused a start while transcribing"
        );
        self.send(text_frame(json!({
            "type": "error",
            "code": "bad_request",
            "message": message,
            "start_refused": true,
        })))
        .await;
    }

    /// Tells one synthesis failure, when it is one to tell.
    async fn tell(&self, failure: &TtsFailure) {
        if let Some((code, message)) = failure.frame() {
            self.error(code, &message).await;
        }
    }

    /// Runs one command as the signed-in Account and wakes the Bots it queued.
    async fn execute(&self, call: CommandCall) -> Result<Outcome, ApiError> {
        let context = self.server.command_context();
        let outcome =
            crate::commands::execute(&context, &self.account, &self.credential, Id::new(), call)
                .await?;
        for bot in &outcome.queued {
            self.server.runs.enqueue_deps(&self.server.run_deps(), *bot);
        }
        Ok(outcome)
    }

    /// Handles one event from the Model adapter or the transcription session.
    async fn on_loop_event(&mut self, event: LoopEvent) {
        match event {
            LoopEvent::Reply(ReplyEvent::Delta(run, text)) => self.on_delta(run, &text).await,
            LoopEvent::Reply(ReplyEvent::Restart(run)) => self.on_restart(run),
            LoopEvent::Stt { generation, event } => self.on_stt(generation, event).await,
            LoopEvent::Transcribed {
                generation,
                milliseconds,
                result,
            } => {
                self.on_transcribed(generation, milliseconds, result).await;
            }
            LoopEvent::SttOpened { generation, result } => {
                self.on_stt_opened(generation, result).await;
            }
        }
    }

    /// Handles one client text frame.
    async fn on_client_text(&mut self, text: &str) {
        let frame: ClientFrame = match serde_json::from_str(text) {
            Ok(frame) => frame,
            Err(_) => {
                self.error("bad_request", "the voice frame is not valid JSON")
                    .await;
                return;
            }
        };
        match frame.kind.as_str() {
            "start" => self.on_start(frame.mode).await,
            "stop" => self.on_stop().await,
            "barge_in" => {
                let Some(synced) = self.sync_safety_state() else {
                    self.error(
                        "internal",
                        "the conversation state is unavailable; try again in a moment",
                    )
                    .await;
                    return;
                };
                for frame in synced {
                    self.send(text_frame(frame)).await;
                }
                self.on_barge_in();
                self.stop_pending().await;
                // A wait the screen answers stays a wait; otherwise the
                // listener is back to listening.
                let state = if self.waiting.is_empty() {
                    "listening"
                } else {
                    "waiting"
                };
                self.force_state(state, None).await;
            }
            "mode" => self.on_mode(frame.mode),
            "ping" => {
                self.send(text_frame(json!({ "type": "pong" }))).await;
            }
            _ => {
                self.error("bad_request", "the voice frame is not understood")
                    .await
            }
        }
    }

    /// Appends one audio frame to the utterance.
    async fn on_client_audio(&mut self, bytes: &[u8]) {
        if !self.utterance.recording {
            return;
        }
        if bytes.len() > MAX_AUDIO_FRAME_BYTES {
            self.reject_audio("an audio frame is larger than 64 KiB")
                .await;
        } else if self.utterance.pcm.len() + bytes.len() > MAX_UTTERANCE_BYTES {
            self.reject_audio("the utterance is longer than 15 minutes")
                .await;
        } else {
            self.utterance.pcm.extend_from_slice(bytes);
            if let Some(session) = &self.stt_session {
                session.send_pcm16(bytes);
            }
        }
    }

    /// Refuses the rest of an utterance and goes back to listening.
    async fn reject_audio(&mut self, message: &'static str) {
        self.cancel_utterance();
        self.utterance_error("bad_request", message).await;
        self.settle_listening().await;
    }

    /// Starts one utterance: fresh audio, and a realtime transcription
    /// session when the Model offers one.
    async fn on_start(&mut self, mode: Option<String>) {
        self.on_mode(mode);
        // A new start must not throw away the previous utterance while its
        // transcription is still in flight. The client waits for that final;
        // this guard keeps a racing client from silently losing the first
        // utterance.
        if self.transcription_pending() {
            self.refuse_start("the previous utterance is still being transcribed")
                .await;
            return;
        }
        self.cancel_utterance();
        // The audio reservation never trusts a client's hint: the largest
        // billable utterance is the one the socket accepts, and a shorter
        // one bills its measured length when it ends.
        if !self.reserve_transcription(MAX_UTTERANCE_MS).await {
            self.settle_listening().await;
            return;
        }
        self.utterance.recording = true;
        self.start_streaming_stt();
        self.settle_listening().await;
    }

    /// Whether a closed utterance is still waiting for its transcript.
    fn transcription_pending(&self) -> bool {
        !self.utterance.recording
            && (self.stt_task.is_some() || self.finalizing || self.stt_open_task.is_some())
    }

    /// Remembers the mode the client asked for.
    fn on_mode(&mut self, mode: Option<String>) {
        match mode.as_deref() {
            Some("hands_free") => self.mode = "hands_free",
            Some("push_to_talk") => self.mode = "push_to_talk",
            _ => {}
        }
    }

    /// Ends one utterance: a realtime session is committed, a recording goes
    /// to the transcription endpoint, and silence is dropped.
    async fn on_stop(&mut self) {
        if !self.utterance.recording {
            return;
        }
        self.utterance.recording = false;
        if self.utterance.final_text.is_some() {
            self.finish_streaming().await;
        } else if self.utterance.pcm.len() < MIN_UTTERANCE_BYTES {
            // Nothing worth a Provider's while: no Message, no ledger row.
            self.cancel_utterance();
            self.acknowledge_empty_transcript().await;
            self.settle_listening().await;
        } else if let Some(session) = &self.stt_session {
            session.commit();
            self.finalizing = true;
        } else if self.stt_open_task.is_some() {
            // The live handshake has not answered by the end of the
            // utterance: cancel it and take the recording-endpoint fallback
            // (or report there is none) without waiting for the socket.
            self.cancel_stt_tasks();
            if self.enable_http_fallback() {
                self.start_recording_transcription().await;
            } else {
                self.fail_transcription().await;
            }
        } else {
            self.start_recording_transcription().await;
        }
    }

    /// Stops the speech and, unless the Bot waits on the User's answer,
    /// the Run that was producing it.
    fn on_barge_in(&mut self) {
        self.bump_epoch();
        for (_, task) in self.tts_tasks.drain() {
            task.abort();
        }
        self.aborted_tts.clear();
        self.splitter.reset();
        self.speech = Speech::new();
        self.synthesizing = 0;
        self.cancel_utterance();
        self.working_tool = None;
        self.run_outcome = None;
        self.retired_replies.clear();
        for track in self.runs.values_mut() {
            track.deferred_text.clear();
        }
        if self.waiting.is_empty() {
            // The Bot was speaking, thinking, or working: its Run ends as
            // cancelled, exactly as the Chat's Stop ends it.
            let mut runs = Vec::new();
            self.runs.retain(|run, track| {
                if track.quiet {
                    true
                } else {
                    runs.push(*run);
                    false
                }
            });
            self.speak_run = None;
            self.pending_stops.extend(runs);
        }
        // Waiting on the User's Approval, Credential, or takeover: only the
        // speech stops. Nothing is decided and no Run is stopped.
    }

    /// Stops the Runs a barge_in named, in the order they came.
    async fn stop_pending(&mut self) {
        let stops = std::mem::take(&mut self.pending_stops);
        for run in stops {
            // A Run that finished, or never started, has nothing to stop;
            // either way the listener is back to listening.
            if let Err(error) = self.execute(CommandCall::RunStop { run }).await {
                tracing::debug!(
                    target: "neha::voice",
                    event = "voice.session.run_stop",
                    code = error.code().as_str(),
                    chat_id = %self.chat,
                    "a barge-in found no Run to stop"
                );
            }
        }
    }

    /// Forgets the utterance and the realtime session feeding it.
    fn cancel_utterance(&mut self) {
        self.finalizing = false;
        self.cancel_stt_tasks();
        // Dropping the session closes it; its forwarder then ends.
        self.stt_session = None;
        self.fallback_unreserved = false;
        self.utterance.reset();
    }

    /// Aborts in-flight transcription work (a WAV request or a live
    /// handshake) and makes any answer already queued for it stale.
    fn cancel_stt_tasks(&mut self) {
        if let Some(task) = self.stt_task.take() {
            task.abort();
        }
        if let Some(task) = self.stt_open_task.take() {
            task.abort();
        }
        self.stt_generation = self.stt_generation.wrapping_add(1);
    }

    /// Bumps the epoch, so every task of the current reply stops.
    fn bump_epoch(&mut self) {
        self.epoch.send_modify(|epoch| *epoch += 1);
    }

    /// The usage meter of the transcription Model, when one is connected.
    fn transcription_meter(&self) -> Option<RunUsageMeter> {
        self.stt.as_ref().map(|plan| {
            usage_meter(
                &self.server,
                self.account.id,
                &plan.target,
                SpeechRole::Transcribe,
            )
        })
    }

    /// Holds the transcription quota for one utterance; false when refused.
    async fn reserve_transcription(&mut self, milliseconds: u64) -> bool {
        let Some(meter) = self.transcription_meter() else {
            return true;
        };
        match meter
            .begin_attempt(CallEstimate {
                audio_milliseconds: milliseconds,
                ..CallEstimate::default()
            })
            .await
        {
            Ok(reservation) => {
                self.utterance.reservation = reservation;
                true
            }
            Err(detail) => {
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.session.transcribe",
                    ok = false,
                    error_kind = "quota",
                    chat_id = %self.chat,
                    "a voice utterance was refused by quota"
                );
                self.utterance_error("quota", &detail).await;
                false
            }
        }
    }

    /// Switches this conversation to its separate HTTP transcription target,
    /// returning false when the Space has no HTTP-capable Model to fall back
    /// to (a realtime-only Model must never be sent as a WAV upload).
    fn enable_http_fallback(&mut self) -> bool {
        let Some(plan) = self.stt.as_mut() else {
            return false;
        };
        let Some(fallback) = plan.fallback.take() else {
            return false;
        };
        plan.target = fallback;
        plan.streaming = false;
        self.stt_fallback = true;
        // The new target may have a different scope, quota, or credit
        // admission; release the old reservation and admit the fallback's
        // own meter before the WAV request leaves the Space.
        self.utterance.reservation = None;
        self.fallback_unreserved = true;
        true
    }

    /// Ends an utterance whose transcription cannot continue because there is
    /// no HTTP fallback for its realtime-only Model.
    async fn fail_transcription(&mut self) {
        self.finalizing = false;
        self.stt_session = None;
        self.cancel_utterance();
        self.utterance_error(
            "stt_failed",
            "the speech-to-text Provider did not answer; try again",
        )
        .await;
        self.settle_listening().await;
    }

    /// Starts the realtime transcription handshake without blocking the
    /// socket loop; its answer arrives as `LoopEvent::SttOpened`.
    fn start_streaming_stt(&mut self) {
        let Some(plan) = self.stt.as_ref() else {
            return;
        };
        if !plan.streaming || self.stt_fallback {
            return;
        }
        let Some(kind) = streaming_transcribe_kind(&plan.target.model_name) else {
            return;
        };
        let target = plan.target.clone();
        let provider = target.provider_id.to_string();
        self.stt_generation = self.stt_generation.wrapping_add(1);
        let generation = self.stt_generation;
        let server = Arc::clone(&self.server);
        let events = self.events.clone();
        let task = tokio::spawn(async move {
            let request = RealtimeSttRequest {
                base_url: &target.base_url,
                api_key: &target.api_key,
                model: &target.model_name,
                provider: &provider,
                provider_scope: target.scope,
                protocol: target.protocol,
                dialect: SttDialect::from(kind),
                language: None,
            };
            let result = server.model.connect_realtime_stt(request).await;
            let _ = events.send(LoopEvent::SttOpened { generation, result });
        });
        self.stt_open_task = Some(task.abort_handle());
    }

    /// Accepts a realtime transcription handshake, or falls back to the
    /// recording endpoint for this utterance.
    async fn on_stt_opened(
        &mut self,
        generation: u64,
        result: Result<RealtimeSttSession, ModelError>,
    ) {
        if generation != self.stt_generation {
            return;
        }
        self.stt_open_task = None;
        if !self.utterance.recording {
            return;
        }
        match result {
            Ok(mut session) => {
                // Audio captured before the socket answered was buffered in
                // the utterance; feed it now so the live transcript keeps it.
                if !self.utterance.pcm.is_empty() {
                    session.send_pcm16(&self.utterance.pcm);
                }
                // The session's events reach the loop through a forwarder,
                // so the loop keeps the session itself to feed audio.
                let mut receiver =
                    std::mem::replace(session.events(), mpsc::unbounded_channel::<SttEvent>().1);
                let events = self.events.clone();
                tokio::spawn(async move {
                    while let Some(event) = receiver.recv().await {
                        if events.send(LoopEvent::Stt { generation, event }).is_err() {
                            break;
                        }
                    }
                });
                self.stt_session = Some(session);
            }
            Err(error) => {
                tracing::info!(
                    target: "neha::voice",
                    event = "voice.session.stt_fallback",
                    error_kind = error.transport_kind().unwrap_or("upstream"),
                    chat_id = %self.chat,
                    "a realtime transcription session did not open; the recording endpoint serves"
                );
                if !self.enable_http_fallback() {
                    self.fail_transcription().await;
                }
            }
        }
    }

    /// Handles one event of the realtime transcription session. Events from
    /// an older generation, or after the session was already cleared, are
    /// ignored: the adapter always follows an Error with a Closed, and a new
    /// utterance's session may open before the old socket finishes closing.
    async fn on_stt(&mut self, generation: u64, event: SttEvent) {
        if generation != self.stt_generation || self.stt_session.is_none() {
            return;
        }
        match event {
            SttEvent::Ready | SttEvent::SpeechStarted => {}
            SttEvent::Partial(text) => {
                self.send(text_frame(
                    json!({ "type": "partial_transcript", "text": text }),
                ))
                .await;
            }
            SttEvent::Final { text, duration_ms } => {
                self.utterance.final_ms = duration_ms;
                self.utterance.final_text = Some(text);
                if self.finalizing {
                    self.finish_streaming().await;
                }
            }
            SttEvent::Error(error) => {
                self.stt_session = None;
                if !(self.utterance.recording || self.finalizing) {
                    return;
                }
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.session.stt_fallback",
                    error_kind = error.transport_kind().unwrap_or("upstream"),
                    chat_id = %self.chat,
                    "a realtime transcription session failed; the recording endpoint serves"
                );
                if self.enable_http_fallback() {
                    if self.finalizing {
                        self.start_recording_transcription().await;
                    }
                } else {
                    self.fail_transcription().await;
                }
            }
            SttEvent::Closed => {
                self.stt_session = None;
                if !(self.utterance.recording || self.finalizing) {
                    return;
                }
                if self.enable_http_fallback() {
                    if self.finalizing {
                        self.start_recording_transcription().await;
                    }
                } else {
                    self.fail_transcription().await;
                }
            }
        }
    }

    /// Ends a realtime transcription that gave its final text, bills its
    /// measured audio, and hands the words to the Bot.
    async fn finish_streaming(&mut self) {
        self.finalizing = false;
        if let Some(session) = self.stt_session.take() {
            session.finish();
        }
        let Some(text) = self.utterance.final_text.take() else {
            return;
        };
        let milliseconds = self
            .utterance
            .final_ms
            .take()
            .unwrap_or_else(|| self.utterance.milliseconds());
        if let Some(meter) = self.transcription_meter() {
            meter
                .record_transcription_attempt(0, Usage::default(), milliseconds, None)
                .await;
        }
        self.utterance.reservation = None;
        let text = text.trim().to_owned();
        if text.is_empty() {
            self.utterance.reset();
            self.acknowledge_empty_transcript().await;
            self.settle_listening().await;
            return;
        }
        tracing::info!(
            target: "neha::voice",
            event = "voice.session.transcribe",
            ok = true,
            streaming = true,
            duration_ms = milliseconds,
            chars = text.chars().count(),
            chat_id = %self.chat,
            "a voice utterance was transcribed"
        );
        self.complete_utterance(&text).await;
    }

    /// Starts the recording endpoint's transcription without blocking the
    /// socket loop, so a close or a barge-in can abort it and let the
    /// conversation slot go immediately.
    async fn start_recording_transcription(&mut self) {
        self.finalizing = false;
        self.stt_session = None;
        self.cancel_stt_tasks();
        if self.fallback_unreserved {
            self.fallback_unreserved = false;
            // The fallback target may belong to another scope/quota than the
            // original live target; admit it under its own meter before the
            // WAV upload leaves the Space.
            if !self.reserve_transcription(MAX_UTTERANCE_MS).await {
                self.utterance.reset();
                self.settle_listening().await;
                return;
            }
        }
        let generation = self.stt_generation;
        let Some(plan) = self.stt.as_ref() else {
            self.utterance.reset();
            return;
        };
        let target = plan.target.clone();
        let pcm = std::mem::take(&mut self.utterance.pcm);
        let measured_ms = (pcm.len() / PCM16_BYTES_PER_MS) as u64;
        let recording = wav(&pcm);
        let provider = target.provider_id.to_string();
        let server = Arc::clone(&self.server);
        let events = self.events.clone();
        let task = tokio::spawn(async move {
            let request = TranscribeRequest {
                base_url: &target.base_url,
                api_key: &target.api_key,
                model: &target.model_name,
                provider: &provider,
                provider_scope: target.scope,
                protocol: target.protocol,
                media_type: "audio/wav",
                audio: &recording,
            };
            let result = server.model.transcribe(&request).await;
            let _ = events.send(LoopEvent::Transcribed {
                generation,
                milliseconds: measured_ms,
                result,
            });
        });
        self.stt_task = Some(task.abort_handle());
    }

    /// Bills and delivers the recording endpoint's answer when it still
    /// belongs to the current utterance.
    async fn on_transcribed(
        &mut self,
        generation: u64,
        measured_ms: u64,
        result: Result<TranscribeReply, ModelError>,
    ) {
        if generation != self.stt_generation {
            return;
        }
        self.stt_task = None;
        let Some(plan) = self.stt.as_ref() else {
            self.utterance.reset();
            return;
        };
        let target = plan.target.clone();
        let provider = target.provider_id.to_string();
        let meter = self.transcription_meter();
        let reply = match result {
            Ok(reply) => reply,
            Err(error) => {
                let (_, kind, status) = voice_error(error, TRANSCRIPTION);
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.session.transcribe",
                    ok = false,
                    error_kind = kind,
                    status,
                    provider_scope = target.scope.as_str(),
                    model = %target.model_name,
                    "a voice utterance could not be transcribed"
                );
                let code = if kind == "rate_limited" {
                    "rate_limited"
                } else {
                    "stt_failed"
                };
                self.utterance_error(
                    code,
                    "the speech-to-text Provider did not answer; try again",
                )
                .await;
                self.utterance.reset();
                self.settle_listening().await;
                return;
            }
        };
        // The Provider's duration wins; one that reports none bills the
        // recording's own length, which the socket bounded.
        let milliseconds = reply.audio_milliseconds.unwrap_or(measured_ms);
        if let Some(meter) = meter {
            meter
                .record_transcription_attempt(0, reply.usage, milliseconds, None)
                .await;
        }
        self.utterance.reservation = None;
        let text = reply.text.trim().to_owned();
        if text.is_empty() {
            // A successful answer with no words: nothing to send.
            self.utterance.reset();
            self.acknowledge_empty_transcript().await;
            self.settle_listening().await;
            return;
        }
        tracing::info!(
            target: "neha::voice",
            event = "voice.session.transcribe",
            ok = true,
            streaming = false,
            duration_ms = milliseconds,
            chars = text.chars().count(),
            chat_id = %self.chat,
            provider_scope = target.scope.as_str(),
            model = %target.model_name,
            provider = %provider,
            "a voice utterance was transcribed"
        );
        self.complete_utterance(&text).await;
    }

    /// A committed transcription that gave no answer in time goes to the
    /// recording endpoint instead.
    async fn on_finalize_deadline(&mut self) {
        if !self.finalizing {
            return;
        }
        self.stt_session = None;
        self.finalizing = false;
        if self.enable_http_fallback() {
            self.start_recording_transcription().await;
        } else {
            self.fail_transcription().await;
        }
    }

    /// Sends the final transcript and hands the words to the Bot: a voice
    /// answer to a waiting Question, or an ordinary Message.
    async fn complete_utterance(&mut self, text: &str) {
        self.send(text_frame(
            json!({ "type": "final_transcript", "text": text }),
        ))
        .await;
        self.utterance.reset();
        // The ApprovalRequested/QuestionRequested record event may still be
        // queued behind this transcript event; the projected state already
        // knows the wait, so merge it before deciding to send anything.
        let Some(synced) = self.sync_safety_state() else {
            self.error(
                "internal",
                "the conversation state is unavailable; try again in a moment",
            )
            .await;
            return;
        };
        for frame in synced {
            self.send(text_frame(frame)).await;
        }
        if self.waiting.is_empty() {
            self.dispatch_message(text.to_owned()).await;
            return;
        }
        let Some(WaitEntry {
            waiting:
                Waiting::Question {
                    run,
                    question,
                    options,
                },
            summary,
        }) = self.waiting.take_only_question()
        else {
            // Any Approval, Vault request, takeover, or second wait keeps the
            // words from dispatching a Message or deciding a card. Tell the
            // client waiting again even when its state was already waiting.
            self.force_state("waiting", None).await;
            return;
        };
        let decision = QuestionDecision::Answered {
            text: text.to_owned(),
            option: matching_option(&options, text),
        };
        match self
            .execute(CommandCall::QuestionDecide { question, decision })
            .await
        {
            Ok(_) => self.set_state("thinking", None).await,
            Err(error) => {
                self.error("bad_request", error.message()).await;
                // A Question that is gone, or already answered, no longer
                // waits; any other refusal keeps the wait.
                if matches!(error.code(), ErrorCode::NotFound | ErrorCode::Conflict) {
                    self.set_state("thinking", None).await;
                } else {
                    self.waiting.insert(
                        Waiting::Question {
                            run,
                            question,
                            options,
                        },
                        summary,
                    );
                    self.force_state("waiting", None).await;
                }
            }
        }
    }

    /// Records the listener's words as an ordinary Message and follows the
    /// Run they start.
    async fn dispatch_message(&mut self, text: String) {
        let call = CommandCall::MessageSend(MessageSend {
            chat: self.chat,
            text,
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: Some(InFlightMode::Steer),
            app_context: Vec::new(),
            locale: None,
        });
        match self.execute(call).await {
            Ok(outcome) => {
                if let Ok(result) =
                    serde_json::from_value::<MessageSendResult>(outcome.result.clone())
                {
                    for target in result.targets {
                        self.runs.entry(target.run()).or_default();
                        if self.speak_run.is_none()
                            && self
                                .runs
                                .get(&target.run())
                                .is_some_and(|track| track.eligible && !track.quiet)
                        {
                            self.speak_run = Some(target.run());
                        }
                    }
                }
                self.run_outcome = None;
                self.set_state("thinking", None).await;
            }
            Err(error) => {
                self.error("run_failed", error.message()).await;
                self.settle_listening().await;
            }
        }
    }

    /// Feeds one text delta of a followed Run to the sentence splitter and
    /// queues what it completes.
    async fn on_delta(&mut self, run: Id, text: &str) {
        if self.speak_run == Some(run) {
            self.working_tool = None;
            let sentences = self.splitter.push(text);
            for sentence in sentences {
                self.enqueue_sentence(sentence, run);
            }
            self.pump();
            self.promote_speaker();
            return;
        }
        let Some(track) = self.runs.get_mut(&run) else {
            return;
        };
        if !track.eligible || track.quiet {
            return;
        }
        track.deferred_text.push_str(text);
        self.promote_speaker();
    }

    /// A restarted Provider attempt streamed text that is void: the sentence
    /// buffer and every unsent sentence go, while the head keeps playing.
    fn on_restart(&mut self, run: Id) {
        if self.speak_run != Some(run) {
            if let Some(track) = self.runs.get_mut(&run) {
                track.deferred_text.clear();
            }
            return;
        }
        self.splitter.reset();
        let dropped = self.speech.drop_unsent_for(run);
        for seq in dropped {
            if let Some(task) = self.tts_tasks.remove(&seq) {
                task.abort();
                self.aborted_tts.insert(seq);
                self.synthesizing = self.synthesizing.saturating_sub(1);
            }
        }
        self.pump();
    }

    /// Queues one sentence for speech after a light Markdown cleanup.
    fn enqueue_sentence(&mut self, sentence: String, owner: Id) {
        let spoken = strip_inline(&sentence);
        let spoken = spoken.trim();
        if spoken.is_empty() {
            return;
        }
        self.speech.push(spoken.to_owned(), owner);
    }

    /// Speaks the sentence still buffering once the text before it is
    /// complete.
    fn flush_sentences(&mut self, owner: Id) {
        if let Some(rest) = self.splitter.finish() {
            self.enqueue_sentence(rest, owner);
        }
        self.pump();
    }

    /// Starts synthesizing queued sentences, up to the concurrency bound.
    fn pump(&mut self) {
        let Some((target, wire)) = self
            .tts
            .as_ref()
            .map(|plan| (plan.target.clone(), plan.wire))
        else {
            return;
        };
        let slots = MAX_SYNTHESIZING.saturating_sub(self.synthesizing);
        let due: Vec<(u32, String)> = self.speech.due(slots).collect();
        for (seq, text) in due {
            self.speech.start(seq);
            self.synthesizing += 1;
            let task = spawn_synthesis(Synthesis {
                server: Arc::clone(&self.server),
                account: self.account.id,
                bot: self.bot,
                bot_name: self.bot_name.clone(),
                target: target.clone(),
                wire,
                text,
                seq,
                epoch: *self.epoch.borrow(),
                epoch_rx: self.epoch.subscribe(),
                audio: self.audio.clone(),
            });
            self.tts_tasks.insert(seq, task);
        }
    }

    /// Handles audio, or the end, of one sentence being synthesized.
    async fn on_audio(&mut self, event: AudioEvent) {
        let current = *self.epoch.borrow();
        match event {
            AudioEvent::Chunk { epoch, seq, bytes } => {
                if epoch != current || bytes.is_empty() {
                    return;
                }
                let is_head = self
                    .speech
                    .head
                    .as_ref()
                    .is_some_and(|head| head.seq == seq);
                if is_head {
                    // The first audio of the head tells the client the
                    // sentence started; later chunks only follow.
                    let opening = self.speech.head.as_mut().and_then(|head| {
                        if head.announced {
                            None
                        } else {
                            head.announced = true;
                            Some(head.text.clone())
                        }
                    });
                    if let Some(text) = opening {
                        self.announce(seq, &text).await;
                    }
                    self.send(audio_frame(seq, bytes)).await;
                } else {
                    self.speech.buffer(seq, bytes);
                    // The head sentence may not have been chosen yet: the
                    // first audio of the next sentence starts its streaming
                    // announcement instead of waiting for its final chunk.
                    self.advance().await;
                }
            }
            AudioEvent::Done { epoch, seq, result } => {
                // A completion from an older generation must not free a slot
                // of the current one: barge-in already reset the count, and
                // late old tasks may finish after new sentences started.
                if epoch != current {
                    return;
                }
                if self.aborted_tts.remove(&seq) {
                    // A Provider restart already freed this slot when it
                    // aborted the task; a Done that was already queued must
                    // not free a second one.
                    return;
                }
                self.tts_tasks.remove(&seq);
                let _ = retire_synthesis(epoch == current, &mut self.synthesizing);
                let is_head = self
                    .speech
                    .head
                    .as_ref()
                    .is_some_and(|head| head.seq == seq);
                if is_head {
                    self.finish_head(seq, result).await;
                } else if let Some(pending) = self.speech.waiting.get_mut(&seq) {
                    pending.done = true;
                    pending.failed = result.err();
                }
                self.advance().await;
                self.pump();
                self.settle().await;
            }
        }
    }

    /// Tells the client a sentence started; its text lets the client filter
    /// its own playback out of the microphone.
    async fn announce(&mut self, seq: u32, text: &str) {
        // Trailing speech of an earlier reply must not hide a wait that has
        // already arrived: the listener still answers on screen.
        if self.waiting.is_empty() {
            self.set_state("speaking", None).await;
        }
        self.send(text_frame(
            json!({ "type": "speaking", "seq": seq, "text": text }),
        ))
        .await;
    }

    /// Ends the sentence being sent: a sentence that produced audio ends
    /// with `audio_end`; one that produced none is told or skipped.
    async fn finish_head(&mut self, seq: u32, result: Result<(), TtsFailure>) {
        let announced = self.speech.head.as_ref().is_some_and(|head| head.announced);
        if announced {
            self.send(text_frame(json!({ "type": "audio_end", "seq": seq })))
                .await;
        }
        // A failure after the first audio still truncated the sentence; the
        // listener must hear that instead of a clean audio_end.
        if let Err(failure) = &result {
            self.tell(failure).await;
        }
        self.speech.head = None;
        self.speech.sent_upto = seq;
    }

    /// Sends the next finished sentences whole and starts streaming the
    /// next unfinished one.
    async fn advance(&mut self) {
        while self.speech.head.is_none() {
            let next = self.speech.sent_upto + 1;
            if next >= self.speech.next_seq {
                break;
            }
            if self.speech.dropped.remove(&next) {
                self.speech.sent_upto = next;
                continue;
            }
            let Some(pending) = self.speech.waiting.remove(&next) else {
                self.speech.sent_upto = next;
                continue;
            };
            let bytes: usize = pending.chunks.iter().map(|chunk| chunk.len()).sum();
            self.speech.buffered_bytes = self.speech.buffered_bytes.saturating_sub(bytes);
            if pending.chunks.is_empty() {
                if pending.done {
                    if let Some(failure) = &pending.failed {
                        self.tell(failure).await;
                    }
                    self.speech.sent_upto = next;
                    continue;
                }
                // Not synthesized yet: its audio goes out as it arrives.
                let owner = pending.owner;
                self.speech.head = Some(Head {
                    seq: next,
                    text: pending.text,
                    owner,
                    announced: false,
                });
                break;
            }
            self.announce(next, &pending.text).await;
            for chunk in pending.chunks {
                self.send(audio_frame(next, chunk)).await;
            }
            if pending.done {
                self.send(text_frame(json!({ "type": "audio_end", "seq": next })))
                    .await;
                if let Some(failure) = &pending.failed {
                    self.tell(failure).await;
                }
                self.speech.sent_upto = next;
            } else {
                let owner = pending.owner;
                self.speech.head = Some(Head {
                    seq: next,
                    text: pending.text,
                    owner,
                    announced: true,
                });
                break;
            }
        }
    }

    /// Ends the turn once every followed Run finished and the speech
    /// drained: a failed Run is told, then `done` returns to listening.
    async fn settle(&mut self) {
        self.promote_speaker();
        if self.pending_replies() || !self.speech.drained() || self.synthesizing > 0 {
            return;
        }
        if let Some(outcome) = self.run_outcome.take() {
            if !self.runs_hold() && self.waiting.is_empty() {
                if outcome == RunStatus::Failed {
                    self.error("run_failed", "the Bot's reply failed; check the Chat")
                        .await;
                }
                self.send(text_frame(json!({ "type": "done" }))).await;
                self.set_state("listening", None).await;
            } else {
                self.run_outcome = Some(outcome);
            }
        } else if self.state == Some("speaking") && self.waiting.is_empty() {
            self.set_state("thinking", None).await;
        }
    }

    /// Handles one record event of the Space, following this Chat's Runs.
    async fn on_record_event(&mut self, event: Event) {
        // Every kind read here names its Run; anything else is not this
        // conversation's business.
        let Some(run) = id_at(&event.data, "run") else {
            return;
        };
        let in_chat = id_at(&event.data, "chat") == Some(self.chat);
        let tracked = self.runs.contains_key(&run);
        match event.kind {
            EventKind::RunQueued if in_chat => {
                let quiet = event
                    .data
                    .get("quiet")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let subagent = id_at(&event.data, "subagent");
                let origin = event
                    .data
                    .get("origin")
                    .and_then(|value| serde_json::from_value::<RunOrigin>(value.clone()).ok())
                    .unwrap_or_default();
                let eligible = speak_eligible(quiet, subagent, origin);
                let track = self
                    .runs
                    .entry(run)
                    .or_insert_with(|| RunTrack::new(quiet, eligible));
                track.quiet = quiet;
                track.eligible = eligible;
                if self.speak_run.is_none() && track.eligible && !track.quiet {
                    self.speak_run = Some(run);
                }
            }
            EventKind::RunStarted if in_chat => {
                let subagent = id_at(&event.data, "subagent");
                let track = self
                    .runs
                    .entry(run)
                    .or_insert_with(|| RunTrack::new(false, subagent.is_none()));
                if self.speak_run.is_none() && track.eligible && !track.quiet {
                    self.speak_run = Some(run);
                }
            }
            EventKind::ActionStarted if tracked => {
                if let Some(track) = self.runs.get_mut(&run) {
                    track.actions = track.actions.saturating_add(1);
                }
                if self.speak_run == Some(run) {
                    self.working_tool = str_at(&event.data, "tool");
                }
            }
            EventKind::ActionFinished if tracked => {
                let remaining = self.runs.get_mut(&run).map(|track| {
                    track.actions = track.actions.saturating_sub(1);
                    track.actions
                });
                if remaining == Some(0) && self.speak_run == Some(run) {
                    self.working_tool = None;
                }
            }
            EventKind::ApprovalRequested if tracked => {
                let summary = str_at(&event.data, "summary")
                    .unwrap_or_else(|| "The Bot asks to allow an action.".to_owned());
                self.begin_wait(Waiting::Approval { run }, summary).await;
            }
            EventKind::QuestionRequested if in_chat => {
                let summary = str_at(&event.data["input"], "text")
                    .unwrap_or_else(|| "The Bot asks a question.".to_owned());
                let options = event.data["input"]["options"]
                    .as_array()
                    .map(|options| {
                        options
                            .iter()
                            .filter_map(|option| option.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let Some(question) = id_at(&event.data, "question") else {
                    return;
                };
                let track = self.runs.entry(run).or_default();
                if self.speak_run.is_none() && track.eligible && !track.quiet {
                    self.speak_run = Some(run);
                }
                self.begin_wait(
                    Waiting::Question {
                        run,
                        question,
                        options,
                    },
                    summary,
                )
                .await;
            }
            EventKind::VaultRequested if tracked => {
                let summary = str_at(&event.data, "name").map_or_else(
                    || "The Bot needs a credential.".to_owned(),
                    |name| format!("The Bot needs a credential: {name}."),
                );
                self.begin_wait(Waiting::Credential { run }, summary).await;
            }
            EventKind::RunWaiting if tracked => {
                let summary = str_at(&event.data, "text")
                    .unwrap_or_else(|| "The Bot waits for the screen.".to_owned());
                self.begin_wait(Waiting::Takeover { run }, summary).await;
            }
            EventKind::RunResumed
            | EventKind::ApprovalDecided
            | EventKind::ApprovalExpired
            | EventKind::QuestionDecided
            | EventKind::QuestionExpired
            | EventKind::VaultAnswered
            | EventKind::VaultDeclined
            | EventKind::VaultRequestGranted
            | EventKind::CredentialExpired => {
                // The wait ended on screen; only that Run's wait ends. When
                // another Run still waits, the Dock keeps waiting on it.
                if self.waiting.resolve(run).is_some() && self.state == Some("waiting") {
                    if let Some(entry) = self.waiting.latest() {
                        self.send(text_frame(entry.frame())).await;
                    } else if self.speak_run.is_none() && !self.runs_hold() {
                        self.set_state("listening", None).await;
                    } else {
                        self.set_state("thinking", None).await;
                    }
                }
                if self.speak_run.is_none()
                    && self
                        .runs
                        .get(&run)
                        .is_some_and(|track| track.eligible && !track.quiet)
                {
                    self.speak_run = Some(run);
                }
                if self.waiting.is_empty() && self.run_outcome.is_some() {
                    self.settle().await;
                }
            }
            // A step that ends on tool calls, or a Run that ends, completes
            // the text before it: the unfinished sentence is spoken too.
            EventKind::RunStep if tracked && self.speak_run == Some(run) => {
                self.flush_sentences(run);
            }
            EventKind::RunFinished => {
                let Some(track) = self.runs.remove(&run) else {
                    return;
                };
                let was_speaker = self.speak_run == Some(run);
                if was_speaker {
                    self.speak_run = None;
                    self.flush_sentences(run);
                }
                if track.eligible && !track.quiet && !track.deferred_text.is_empty() {
                    self.retired_replies
                        .push_back((run, track.deferred_text.clone()));
                }
                let status = serde_json::from_value::<RunStatus>(event.data["status"].clone()).ok();
                if self.waiting.resolve(run).is_some() && self.state == Some("waiting") {
                    if let Some(entry) = self.waiting.latest() {
                        self.send(text_frame(entry.frame())).await;
                    } else if self.speak_run.is_none() && !self.runs_hold() {
                        self.set_state("listening", None).await;
                    } else {
                        self.set_state("thinking", None).await;
                    }
                }
                self.promote_speaker();
                if was_speaker {
                    self.working_tool = None;
                    match status {
                        // A stop from the Chat, or a barge-in that already
                        // said it: nothing to tell, back to listening.
                        Some(RunStatus::Cancelled) | None => {
                            if self.waiting.is_empty() {
                                if self.runs_hold() || self.pending_replies() {
                                    self.set_state("thinking", None).await;
                                } else {
                                    self.set_state("listening", None).await;
                                }
                            }
                        }
                        Some(RunStatus::Failed) => self.run_outcome = Some(RunStatus::Failed),
                        Some(status) => {
                            if !matches!(self.run_outcome, Some(RunStatus::Failed)) {
                                self.run_outcome = Some(status);
                            }
                        }
                    }
                    self.settle().await;
                } else {
                    if track.eligible && !track.quiet {
                        match status {
                            Some(RunStatus::Failed) => {
                                self.run_outcome = Some(RunStatus::Failed);
                            }
                            Some(RunStatus::Cancelled) | None => {}
                            Some(status) => {
                                if !matches!(self.run_outcome, Some(RunStatus::Failed)) {
                                    self.run_outcome = Some(status);
                                }
                            }
                        }
                    }
                    if self.run_outcome.is_some() {
                        self.settle().await;
                    } else if self.speak_run.is_none()
                        && self.waiting.is_empty()
                        && !self.runs_hold()
                        && !self.pending_replies()
                        && self.state == Some("thinking")
                    {
                        self.set_state("listening", None).await;
                    }
                }
            }
            _ => {}
        }
    }

    /// Tells the listener what the Bot waits for and that only the screen
    /// answers it, except for a Question.
    async fn begin_wait(&mut self, waiting: Waiting, summary: String) {
        let kind = waiting.kind();
        self.working_tool = None;
        let frame = json!({ "type": "waiting", "kind": kind, "summary": summary });
        self.waiting.insert(waiting, summary);
        self.send(text_frame(frame)).await;
        self.set_state("waiting", None).await;
        self.promote_speaker();
    }

    /// A tool has run long enough: the listener hears the Bot is working,
    /// unless it is already speaking.
    async fn on_working_timer(&mut self) {
        if let Some(tool) = self.working_tool.take()
            && matches!(self.state, Some("thinking" | "working"))
        {
            self.set_state("working", Some(tool)).await;
        }
    }
}

/// Everything one sentence's synthesis needs, owned by its task.
struct Synthesis {
    server: Arc<SpaceServer>,
    account: Id,
    bot: Id,
    bot_name: String,
    target: Target,
    wire: TtsWire,
    text: String,
    seq: u32,
    epoch: u64,
    epoch_rx: watch::Receiver<u64>,
    audio: mpsc::Sender<AudioEvent>,
}

/// The ledger side of one synthesis: its meter, the quota it holds until the
/// Provider accepts, and whether the attempt was billed.
struct Billing {
    meter: RunUsageMeter,
    reservation: Option<ReservationGuard>,
    recorded: bool,
    chars: u64,
}

impl Billing {
    /// Writes the speech row once, when the Provider accepted the sentence.
    async fn record(&mut self) {
        if self.recorded {
            return;
        }
        self.recorded = true;
        self.meter
            .record_speech_attempt(0, self.chars, Usage::default(), None)
            .await;
        self.reservation = None;
    }
}

/// Starts synthesizing one sentence; it reports its audio and its end to
/// the loop, and stops when the loop's epoch moves past it. The returned
/// handle lets the conversation abort the task on a barge-in or close.
fn spawn_synthesis(synthesis: Synthesis) -> AbortHandle {
    let task = tokio::spawn(async move {
        let result = synthesize(&synthesis).await;
        if let Err(failure) = &result {
            tracing::warn!(
                target: "neha::voice",
                event = "voice.session.speech",
                ok = false,
                error_kind = failure.kind(),
                seq = synthesis.seq,
                "a sentence was not spoken"
            );
        }
        let _ = synthesis
            .audio
            .send(AudioEvent::Done {
                epoch: synthesis.epoch,
                seq: synthesis.seq,
                result,
            })
            .await;
    });
    task.abort_handle()
}

/// Retires one synthesis task: only a completion of the current generation
/// frees a concurrency slot. Returns whether the slot was freed.
fn retire_synthesis(current: bool, active: &mut usize) -> bool {
    if !current {
        return false;
    }
    *active = active.saturating_sub(1);
    true
}

/// Synthesizes one sentence and streams its audio to the loop.
async fn synthesize(synthesis: &Synthesis) -> Result<(), TtsFailure> {
    let mut epoch_rx = synthesis.epoch_rx.clone();
    let _ = epoch_rx.borrow_and_update();
    if *epoch_rx.borrow() != synthesis.epoch {
        return Err(TtsFailure::Superseded);
    }
    // Admit the call before the Provider hears the sentence.
    let chars = u64::try_from(synthesis.text.chars().count()).unwrap_or(u64::MAX);
    let meter = usage_meter(
        &synthesis.server,
        synthesis.account,
        &synthesis.target,
        SpeechRole::Synthesize,
    )
    .with_bot(synthesis.bot, synthesis.bot_name.clone());
    let reservation = tokio::select! {
        _ = epoch_rx.changed() => return Err(TtsFailure::Superseded),
        admitted = meter.begin_attempt(CallEstimate {
            tts_characters: chars,
            ..CallEstimate::default()
        }) => admitted.map_err(TtsFailure::Quota)?,
    };
    if *epoch_rx.borrow() != synthesis.epoch {
        return Err(TtsFailure::Superseded);
    }
    let mut billing = Billing {
        meter,
        reservation,
        recorded: false,
        chars,
    };
    let result = match synthesis.wire {
        TtsWire::Cosyvoice => match speak_cosyvoice(synthesis, &mut billing, &mut epoch_rx).await {
            Ok(()) => Ok(()),
            Err(failure @ (TtsFailure::Quota(_) | TtsFailure::Superseded)) => Err(failure),
            // A session that failed before any audio goes to the speech
            // endpoint for the same sentence; nothing was billed yet.
            Err(failure) if !billing.recorded => {
                tracing::info!(
                    target: "neha::voice",
                    event = "voice.session.tts_fallback",
                    error_kind = failure.kind(),
                    seq = synthesis.seq,
                    "a CosyVoice session did not speak; the speech endpoint serves"
                );
                speak_http(synthesis, &mut billing, &mut epoch_rx).await
            }
            Err(failure) => Err(failure),
        },
        TtsWire::Http => speak_http(synthesis, &mut billing, &mut epoch_rx).await,
    };
    drop(billing);
    if result.is_ok() {
        tracing::info!(
            target: "neha::voice",
            event = "voice.session.speech",
            ok = true,
            wire = synthesis.wire.as_str(),
            seq = synthesis.seq,
            chars,
            "a sentence was spoken"
        );
    }
    result
}

/// Sends one audio chunk to the loop; false when the conversation ended.
async fn forward(
    synthesis: &Synthesis,
    epoch_rx: &mut watch::Receiver<u64>,
    bytes: Vec<u8>,
) -> Result<(), TtsFailure> {
    let sent = tokio::select! {
        _ = epoch_rx.changed() => false,
        sent = synthesis
            .audio
            .send(AudioEvent::Chunk {
                epoch: synthesis.epoch,
                seq: synthesis.seq,
                bytes,
            }) => sent.is_ok(),
    };
    if sent {
        Ok(())
    } else {
        Err(TtsFailure::Superseded)
    }
}

/// Streams one sentence through the OpenAI-compatible speech endpoint.
async fn speak_http(
    synthesis: &Synthesis,
    billing: &mut Billing,
    epoch_rx: &mut watch::Receiver<u64>,
) -> Result<(), TtsFailure> {
    let provider = synthesis.target.provider_id.to_string();
    let request = SynthesizeRequest {
        base_url: &synthesis.target.base_url,
        api_key: &synthesis.target.api_key,
        model: &synthesis.target.model_name,
        provider: &provider,
        provider_scope: synthesis.target.scope,
        protocol: synthesis.target.protocol,
        input: &synthesis.text,
        voice: default_voice_for(&synthesis.target.model_name).or_else(|| {
            // A CosyVoice sentence that fell back to the HTTP endpoint still
            // needs the model-family voice it would have used on the socket.
            streaming_tts_kind(&synthesis.target.model_name)
                .and_then(|_| default_cosyvoice_voice(&synthesis.target.model_name))
        }),
        format: SpeechAudioFormat::Pcm,
    };
    let stream = tokio::select! {
        _ = epoch_rx.changed() => return Err(TtsFailure::Superseded),
        stream = synthesis.server.model.synthesize_stream(request) => {
            stream.map_err(TtsFailure::Upstream)?
        }
    };
    if *epoch_rx.borrow() != synthesis.epoch {
        return Err(TtsFailure::Superseded);
    }
    // The Provider accepted the sentence: the attempt is billed now, before
    // the first byte, so a disconnect mid-sentence cannot lose the row.
    billing.record().await;
    let mut stream = stream.into_byte_stream();
    loop {
        let chunk = tokio::select! {
            _ = epoch_rx.changed() => return Err(TtsFailure::Superseded),
            chunk = stream.next() => match chunk {
                Some(Ok(chunk)) => chunk,
                Some(Err(_)) => return Err(TtsFailure::Stream),
                None => break,
            },
        };
        if !chunk.is_empty() {
            forward(synthesis, epoch_rx, chunk).await?;
        }
    }
    Ok(())
}

/// Streams one sentence through a CosyVoice realtime session.
async fn speak_cosyvoice(
    synthesis: &Synthesis,
    billing: &mut Billing,
    epoch_rx: &mut watch::Receiver<u64>,
) -> Result<(), TtsFailure> {
    let provider = synthesis.target.provider_id.to_string();
    let request = CosyVoiceRequest {
        base_url: &synthesis.target.base_url,
        api_key: &synthesis.target.api_key,
        model: &synthesis.target.model_name,
        provider: &provider,
        provider_scope: synthesis.target.scope,
        protocol: synthesis.target.protocol,
        voice: None,
        sample_rate: PLAYBACK_SAMPLE_RATE,
    };
    let mut session = tokio::select! {
        _ = epoch_rx.changed() => return Err(TtsFailure::Superseded),
        session = synthesis.server.model.connect_cosyvoice_tts(request) => {
            session.map_err(TtsFailure::Upstream)?
        }
    };
    if *epoch_rx.borrow() != synthesis.epoch {
        return Err(TtsFailure::Superseded);
    }
    session.send_text(&synthesis.text);
    session.finish();
    let mut spoken = false;
    loop {
        let event = tokio::select! {
            _ = epoch_rx.changed() => return Err(TtsFailure::Superseded),
            event = session.events().recv() => match event {
                Some(event) => event,
                None => break,
            },
        };
        match event {
            TtsEvent::Audio(bytes) if !bytes.is_empty() => {
                // The session's first audio is the moment the sentence is
                // billed: a task that failed before it costs nothing.
                billing.record().await;
                spoken = true;
                forward(synthesis, epoch_rx, bytes).await?;
            }
            TtsEvent::Audio(_) => {}
            TtsEvent::Finished => return Ok(()),
            TtsEvent::Error(error) => return Err(TtsFailure::Upstream(error)),
            TtsEvent::Closed => break,
        }
    }
    if spoken {
        Ok(())
    } else {
        Err(TtsFailure::Stream)
    }
}

/// The shortest buffer a punctuation mark completes.
const MIN_SENTENCE_CHARS: usize = 10;

/// The longest buffer kept without a punctuation mark.
const MAX_SENTENCE_CHARS: usize = 120;

/// The punctuation marks that end a sentence.
const BREAKERS: [char; 14] = [
    '。', '！', '？', '；', '，', '、', '.', '!', '?', ',', ';', ':', '：', '…',
];

/// The marks that belong to the punctuation before them.
const CLOSERS: [char; 10] = ['”', '’', '」', '』', '）', ')', '】', ']', '》', '"'];

/// Returns whether one character ends a sentence.
fn is_breaker(character: char) -> bool {
    BREAKERS.contains(&character)
}

/// Returns whether one character closes the punctuation before it.
fn is_closer(character: char) -> bool {
    CLOSERS.contains(&character)
}

/// Cuts a streamed reply into sentences as its text arrives.
///
/// A buffer of at least [`MIN_SENTENCE_CHARS`] characters that meets a
/// punctuation mark, or a line break, completes a sentence once the marks
/// after it are read. A buffer that outgrows [`MAX_SENTENCE_CHARS`] without
/// any is cut at its last blank. Nothing here reads a Provider or keeps
/// more than the unfinished sentence.
#[derive(Debug, Default)]
pub(crate) struct SentenceSplitter {
    buffer: String,
    /// A punctuation mark ended the buffer; the next character decides
    /// whether the sentence is complete.
    pending_break: bool,
    /// The pending break sits at or past the minimum length.
    armed: bool,
    /// The pending break was a line break, which never joins a sentence.
    pending_space: bool,
}

impl SentenceSplitter {
    /// An empty splitter.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Feeds one text delta and returns the sentences it completed.
    pub(crate) fn push(&mut self, delta: &str) -> Vec<String> {
        let mut sentences = Vec::new();
        for character in delta.chars() {
            match character {
                '\r' => {}
                '\n' => {
                    self.pending_break = true;
                    self.pending_space = true;
                    if self.buffer.chars().count() >= MIN_SENTENCE_CHARS {
                        self.armed = true;
                    }
                }
                character if is_breaker(character) => {
                    self.buffer.push(character);
                    self.pending_break = true;
                    if self.buffer.chars().count() >= MIN_SENTENCE_CHARS {
                        self.armed = true;
                    }
                }
                character if is_closer(character) => {
                    self.buffer.push(character);
                }
                character => {
                    if self.pending_break {
                        if self.armed {
                            sentences.extend(self.take());
                        } else if self.pending_space {
                            self.buffer.push(' ');
                        }
                        self.pending_break = false;
                        self.armed = false;
                        self.pending_space = false;
                    }
                    self.buffer.push(character);
                    if self.buffer.chars().count() > MAX_SENTENCE_CHARS {
                        sentences.extend(self.cut());
                    }
                }
            }
        }
        sentences
    }

    /// Returns the unfinished sentence, when one is left.
    pub(crate) fn finish(&mut self) -> Option<String> {
        self.take()
    }

    /// Forgets the unfinished sentence.
    pub(crate) fn reset(&mut self) {
        self.buffer.clear();
        self.pending_break = false;
        self.armed = false;
        self.pending_space = false;
    }

    /// Hands back the buffer as one sentence.
    fn take(&mut self) -> Option<String> {
        let sentence = self.buffer.trim().to_owned();
        self.reset();
        (!sentence.is_empty()).then_some(sentence)
    }

    /// Cuts an overlong buffer at its last blank, or at its end.
    fn cut(&mut self) -> Option<String> {
        let cut = self
            .buffer
            .char_indices()
            .filter(|(_, character)| character.is_whitespace())
            .map(|(index, _)| index)
            .next_back()
            .unwrap_or(self.buffer.len());
        let sentence = self.buffer[..cut].to_owned();
        self.buffer.replace_range(..cut, "");
        self.pending_break = false;
        self.armed = false;
        self.pending_space = false;
        (!sentence.trim().is_empty()).then(|| sentence.trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Head, Id, MAX_SENTENCE_CHARS, PCM16_BYTES_PER_MS, SentenceSplitter, Speech, WaitSet,
        Waiting, matching_option, retire_synthesis, wav,
    };

    #[test]
    fn chinese_sentences_complete_at_punctuation_after_ten_characters() {
        let mut splitter = SentenceSplitter::new();
        assert!(
            splitter.push("今天天气真的很").is_empty(),
            "too short to speak"
        );
        let sentences = splitter.push("不错，我们一起出去走走吧。然后");
        assert_eq!(
            sentences,
            vec![
                "今天天气真的很不错，".to_owned(),
                "我们一起出去走走吧。".to_owned()
            ],
            "the comma completes the first sentence; the next long one completes before the tail"
        );
        let sentences = splitter.push("再回来。");
        assert!(sentences.is_empty(), "the short tail waits for the finish");
        assert_eq!(splitter.finish().as_deref(), Some("然后再回来。"));
        assert_eq!(splitter.finish(), None, "nothing is left twice");
    }

    #[test]
    fn english_sentences_keep_closing_marks_and_short_clauses() {
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push("Hi, this is a longer answer! Great.");
        assert_eq!(
            sentences,
            vec!["Hi, this is a longer answer!".to_owned()],
            "a short clause stays; the exclamation completes once its follower is read"
        );
        assert_eq!(splitter.finish().as_deref(), Some("Great."));
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push("He said \"hello there\" and left.");
        assert_eq!(sentences.len(), 0);
        assert_eq!(
            splitter.finish().as_deref(),
            Some("He said \"hello there\" and left.")
        );
    }

    #[test]
    fn consecutive_marks_stay_with_their_sentence() {
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push("你真的确定要这样做吗？！我");
        assert_eq!(sentences, vec!["你真的确定要这样做吗？！".to_owned()]);
        let sentences = splitter.push("不同意。");
        assert!(sentences.is_empty());
        assert_eq!(splitter.finish().as_deref(), Some("我不同意。"));
    }

    #[test]
    fn line_breaks_complete_sentences_and_collapse_otherwise() {
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push("第一行已经足够长的内容\n第二行\n短");
        assert_eq!(sentences, vec!["第一行已经足够长的内容".to_owned()]);
        assert_eq!(splitter.finish().as_deref(), Some("第二行 短"));
    }

    #[test]
    fn an_unpunctuated_buffer_is_cut_at_its_last_blank() {
        let mut splitter = SentenceSplitter::new();
        let long = "word ".repeat(40);
        let sentences = splitter.push(&long);
        let first = sentences.first().expect("an overlong buffer is cut");
        assert!(
            first.chars().count() >= 100 && !first.ends_with(' '),
            "the cut lands at a blank and trims it: {first:?}"
        );
        assert!(first.chars().count() <= MAX_SENTENCE_CHARS);
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push(&"字".repeat(MAX_SENTENCE_CHARS + 5));
        assert_eq!(
            sentences.first().map(|sentence| sentence.chars().count()),
            Some(MAX_SENTENCE_CHARS + 1),
            "no blank means the buffer is cut as soon as it outgrows the cap"
        );
        assert_eq!(
            splitter.finish().map(|sentence| sentence.chars().count()),
            Some(4),
            "the rest stays buffered"
        );
    }

    #[test]
    fn deltas_may_split_a_mark_and_empty_input_yields_nothing() {
        let mut splitter = SentenceSplitter::new();
        assert!(splitter.push("").is_empty());
        let mut sentences = Vec::new();
        for piece in ["这是一个足够长的句子", "。", "尾巴"] {
            sentences.extend(splitter.push(piece));
        }
        assert_eq!(sentences, vec!["这是一个足够长的句子。".to_owned()]);
        assert_eq!(splitter.finish().as_deref(), Some("尾巴"));
        splitter.reset();
        assert_eq!(splitter.finish(), None);
    }

    #[test]
    fn a_recording_is_wrapped_as_a_16k_mono_wav() {
        let pcm = vec![0_u8; 3200];
        let wav = wav(&pcm);
        assert_eq!(wav.len(), 44 + 3200);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 36 + 3200);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 3200);
        assert_eq!(PCM16_BYTES_PER_MS, 32);
    }

    #[test]
    fn a_spoken_option_matches_ignoring_case_and_whitespace() {
        let options = vec!["Deploy now".to_owned(), "Roll back".to_owned()];
        assert_eq!(matching_option(&options, "  deploy   NOW "), Some(0));
        assert_eq!(matching_option(&options, "rollback"), None);
        assert_eq!(matching_option(&options, "let's roll back"), None);
    }
    #[test]
    fn two_waiting_runs_resolve_independently_and_keep_voice_closed() {
        let mut waits = WaitSet::default();
        let first = Id::new();
        let second = Id::new();
        waits.insert(Waiting::Approval { run: first }, "first".to_owned());
        waits.insert(Waiting::Approval { run: second }, "second".to_owned());
        assert_eq!(
            waits.latest().map(|entry| entry.summary.as_str()),
            Some("second")
        );
        assert!(
            waits.take_only_question().is_none(),
            "two Approvals are not answerable by voice"
        );
        assert!(
            !waits.is_empty(),
            "a barge-in must not stop Runs while an Approval remains"
        );
        assert!(waits.resolve(first).is_some());
        assert!(waits.resolve(first).is_none(), "one resolve per Run");
        assert!(
            !waits.is_empty(),
            "resolving the older wait keeps the newer Approval waiting"
        );
        assert_eq!(
            waits.latest().map(|entry| entry.summary.as_str()),
            Some("second")
        );
        assert!(waits.resolve(second).is_some());
        assert!(waits.is_empty());
    }

    #[test]
    fn a_question_is_answerable_only_when_it_is_the_only_wait() {
        let mut waits = WaitSet::default();
        let question = Id::new();
        let approval = Id::new();
        let entry = |summary: &str| {
            (
                Waiting::Question {
                    run: question,
                    question: Id::new(),
                    options: vec!["Yes".to_owned()],
                },
                summary.to_owned(),
            )
        };
        let (waiting, summary) = entry("which one");
        waits.insert(waiting, summary);
        let taken = waits
            .take_only_question()
            .expect("a sole Question is answerable");
        assert_eq!(taken.waiting.kind(), "question");
        assert_eq!(taken.summary, "which one");
        assert!(waits.is_empty());

        let (waiting, summary) = entry("which one");
        waits.insert(waiting, summary);
        waits.insert(
            Waiting::Approval { run: approval },
            "an Approval".to_owned(),
        );
        assert!(
            waits.take_only_question().is_none(),
            "a Question beside an Approval is not answerable by voice"
        );
        assert!(!waits.is_empty());
    }

    #[test]
    fn a_late_old_epoch_completion_does_not_free_a_current_slot() {
        let mut active = 2;
        assert!(!retire_synthesis(false, &mut active));
        assert_eq!(active, 2, "a stale completion must not free a current slot");
        assert!(retire_synthesis(true, &mut active));
        assert_eq!(active, 1);
        assert!(retire_synthesis(true, &mut active));
        assert_eq!(active, 0);
        assert!(retire_synthesis(true, &mut active));
        assert_eq!(active, 0, "the count never underflows");
    }

    #[test]
    fn a_restart_drops_only_its_own_queued_sentences() {
        let mut speech = Speech::new();
        let first = Id::new();
        let second = Id::new();
        let head = speech.push("A head still playing.".to_owned(), first);
        let other = speech.push("Another reply must survive.".to_owned(), second);
        let tail = speech.push("A restarting tail.".to_owned(), first);
        speech.head = Some(Head {
            seq: head,
            text: "A head still playing.".to_owned(),
            owner: first,
            announced: true,
        });
        speech.start(head);
        speech.start(other);
        speech.start(tail);

        let dropped = speech.drop_unsent_for(first);
        assert_eq!(dropped, vec![tail], "only the restarting Run's tail goes");
        assert!(speech.waiting.contains_key(&head), "the head keeps playing");
        assert!(
            speech.waiting.contains_key(&other),
            "another Run's queued reply survives the restart"
        );
        assert!(!speech.waiting.contains_key(&tail));
    }
}
