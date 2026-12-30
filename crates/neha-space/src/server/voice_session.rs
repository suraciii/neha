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
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

/// Configurable voice session timing budgets.
///
/// Production instances use the standard real-time budgets; targeted timeout
/// and cooldown tests override individual budgets on their own running Space
/// instance without branching production code on `cfg(test)`.
pub(crate) struct VoiceSessionTimings {
    native_start_budget_ms: AtomicU64,
    inspect_min_interval_ms: AtomicU64,
    stt_speech_stop_tail_ms: AtomicU64,
    exit_usage_settle_timeout_ms: AtomicU64,
    #[cfg(any(test, feature = "test-support"))]
    native_responses_started: AtomicUsize,
}

impl Default for VoiceSessionTimings {
    fn default() -> Self {
        Self {
            native_start_budget_ms: AtomicU64::new(8_000),
            inspect_min_interval_ms: AtomicU64::new(2_000),
            stt_speech_stop_tail_ms: AtomicU64::new(1_500),
            exit_usage_settle_timeout_ms: AtomicU64::new(500),
            #[cfg(any(test, feature = "test-support"))]
            native_responses_started: AtomicUsize::new(0),
        }
    }
}

impl VoiceSessionTimings {
    pub(crate) fn native_start_budget(&self) -> Duration {
        Duration::from_millis(self.native_start_budget_ms.load(Ordering::Relaxed))
    }

    pub(crate) fn inspect_min_interval(&self) -> Duration {
        Duration::from_millis(self.inspect_min_interval_ms.load(Ordering::Relaxed))
    }

    pub(crate) fn stt_speech_stop_tail(&self) -> Duration {
        Duration::from_millis(self.stt_speech_stop_tail_ms.load(Ordering::Relaxed))
    }

    pub(crate) fn exit_usage_settle_timeout(&self) -> Duration {
        Duration::from_millis(self.exit_usage_settle_timeout_ms.load(Ordering::Relaxed))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_native_start_budget(&self, budget: Duration) {
        let millis = u64::try_from(budget.as_millis()).unwrap_or(u64::MAX);
        self.native_start_budget_ms.store(millis, Ordering::Relaxed);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_inspect_min_interval(&self, interval: Duration) {
        let millis = u64::try_from(interval.as_millis()).unwrap_or(u64::MAX);
        self.inspect_min_interval_ms
            .store(millis, Ordering::Relaxed);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_stt_speech_stop_tail(&self, tail: Duration) {
        let millis = u64::try_from(tail.as_millis()).unwrap_or(u64::MAX);
        self.stt_speech_stop_tail_ms
            .store(millis, Ordering::Relaxed);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_exit_usage_settle_timeout(&self, timeout: Duration) {
        let millis = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        self.exit_usage_settle_timeout_ms
            .store(millis, Ordering::Relaxed);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn note_native_response_started(&self) {
        self.native_responses_started
            .fetch_add(1, Ordering::Release);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn native_responses_started(&self) -> usize {
        self.native_responses_started.load(Ordering::Acquire)
    }
}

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
use neha::record::{Event, EventKind, InFlightMode, RunOrigin, RunStatus};
use neha::surface::{CommandCall, MessageSend, MessageSendResult};
use neha::usage::Usage;
use neha_model_client::speech::default_cosyvoice_voice;
use neha_model_client::{
    CosyVoiceRequest, CosyVoiceSession, ModelError, RealtimeSttRequest, RealtimeSttSession,
    SpeechAudioFormat, SttDialect, SttEagerness, SttEvent, SttTurnDetection, TranscribeReply,
    TranscribeRequest, TtsEvent,
};
use neha_record::billing::RunUsageMeter;
use neha_space_api::voice::{VoiceClientFrame, VoiceServerFrame};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;
use tokio::sync::watch;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use super::sessions::revocation_ends;
use super::socket::stopping_close;
use super::voice::{
    TRANSCRIPTION, Target, acceptable_voice, choose_candidate, conversation_candidates,
    http_transcription_target, parse_language_hint, resolve_target, speech_voice_for, strip_inline,
    synthesize_with_format_fallback, usage_meter, voice_error,
};
use super::{AcceptedSocket, ApiError, Authed, SCREEN_WRITE_LIMIT, SpaceServer};

mod conversation;
mod record_tail;
mod sentence;
mod spoken_filter;
mod state;
mod stt;
mod talker;
mod tts;
mod tts_turn;

// The parts the submodules share with each other.
use self::conversation::Conversation;
#[allow(unused_imports)]
pub(crate) use self::sentence::SentenceSplitter;
use self::spoken_filter::SpokenStream;
use self::state::{
    AudioEvent, DroppedSentence, EchoGuard, Head, LoopEvent, ReplyEvent, RunTrack, Speech,
    Utterance, WaitEntry, WaitSet, Waiting, read_chat_state, speak_eligible, voice_decision,
    waiting_run, wav,
};
use self::stt::SttPlan;
use self::tts::{
    NegotiatedFormat, Synthesis, TtsFailure, TtsPlan, TtsWire, retire_synthesis, spawn_synthesis,
};
use self::tts_turn::{TtsTurn, TtsTurnConfig, spawn_tts_turn};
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

/// The audio kept before a speech start in continuous streaming: two seconds.
const STT_PREBUFFER_BYTES: usize = 2 * 1000 * PCM16_BYTES_PER_MS;

/// How long a committed realtime transcription may take to answer before the
/// utterance goes to the recording endpoint instead.
const FINAL_WAIT: Duration = Duration::from_secs(5);

/// How long a tool may run before the listener hears the Bot is still working.
const WORKING_AFTER: Duration = Duration::from_millis(1500);

#[cfg(any(test, feature = "test-support"))]
pub use crate::commands::plane::{RecordEventsHoldGuard, WorkingDelayGuard};

/// The most sentences synthesized at once.
const MAX_SYNTHESIZING: usize = 3;

/// The most synthesized audio of sentences still waiting their turn.
const MAX_QUEUED_AUDIO_BYTES: usize = 1024 * 1024;

/// The part of the queued-audio bound kept free for the short truncation
/// notice once a reply's tail is dropped.
const TRUNCATION_NOTICE_RESERVE_BYTES: usize = 128 * 1024;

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

/// The longest UI locale tag a conversation keeps.
const MAX_LOCALE_CHARS: usize = 35;

/// The language the conversation's own spoken prompts use.
///
/// This is the client's UI locale, not the transcription language hint: it
/// only picks the language of the Bot's transition and card-brief sentences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Locale {
    English,
    Chinese,
}

/// Normalizes the client's UI locale into the prompts' language.
///
/// A missing, empty, or malformed tag falls back to English rather than
/// refusing the session: the locale is a presentation hint, not a contract.
fn session_locale(raw: Option<&str>) -> Locale {
    let Some(value) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Locale::English;
    };
    let bytes = value.as_bytes();
    let valid = (2..=MAX_LOCALE_CHARS).contains(&bytes.len())
        && bytes[0].is_ascii_alphabetic()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if !valid {
        return Locale::English;
    }
    if bytes[..2].eq_ignore_ascii_case(b"zh") {
        Locale::Chinese
    } else {
        Locale::English
    }
}

/// The query of one voice session: the Chat the conversation is in and the
/// speech preferences the client chose for it.
#[derive(Debug, Deserialize)]
pub(super) struct SessionQuery {
    chat: Id,
    stt_provider: Option<Id>,
    stt_model: Option<Id>,
    tts_provider: Option<Id>,
    tts_model: Option<Id>,
    voice: Option<String>,
    language: Option<String>,
    locale: Option<String>,
    vad: Option<String>,
    /// The client's voice engine protocol; `2` advertises native support.
    voice_protocol: Option<u32>,
    /// The client's starting speaking mode.
    mode: Option<String>,
}

/// The voice-activity-detection preference of one session query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VadPreference {
    /// The Provider's default: OpenAI semantic VAD, Qwen server VAD.
    Auto,
    /// Upstream semantic VAD, which Qwen resolves to server VAD.
    Semantic,
    /// Upstream silence-threshold server VAD.
    Server,
    /// No upstream VAD; the client's start/stop and commit protocol.
    Off,
}

/// The validated speech preferences of one session.
struct SessionPreferences {
    /// The explicit transcription Model, when one was chosen.
    stt: Option<(Id, Id)>,
    /// The explicit synthesis Model, when one was chosen.
    tts: Option<(Id, Id)>,
    /// The explicit synthesis voice, when one was chosen.
    voice: Option<String>,
    /// The language hint the transcription Providers expect.
    language: Option<String>,
    /// The UI locale the Bot's own prompts speak.
    locale: Locale,
    /// The upstream voice-activity-detection preference.
    vad: VadPreference,
    /// The client's starting speaking mode: `hands_free` or `push_to_talk`.
    mode: &'static str,
}

impl SessionPreferences {
    /// Validates the query with the same rules as the dictation and read-aloud
    /// endpoints: a Model override names both ids, a voice is a plain
    /// Provider voice name, and a language is an ISO-639 hint.
    fn from_query(query: &SessionQuery) -> Result<Self, ApiError> {
        let pair = |provider: Option<Id>, model: Option<Id>| match (provider, model) {
            (Some(provider), Some(model)) => Ok(Some((provider, model))),
            (None, None) => Ok(None),
            _ => Err(ApiError::invalid_argument(
                "a voice Model override needs both provider and model",
            )),
        };
        let voice = match query.voice.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(voice) if acceptable_voice(voice) => Some(voice.to_owned()),
            Some(_) => {
                return Err(ApiError::invalid_argument(
                    "the voice must be 1 to 64 characters of letters, digits, '_', '.', or '-'",
                ));
            }
        };
        let vad = match query
            .vad
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            None => VadPreference::Auto,
            Some("semantic_vad") => VadPreference::Semantic,
            Some("server_vad") => VadPreference::Server,
            Some("off") => VadPreference::Off,
            Some(_) => {
                return Err(ApiError::invalid_argument(
                    "the voice activity detection must be semantic_vad, server_vad, or off",
                ));
            }
        };
        Ok(Self {
            stt: pair(query.stt_provider, query.stt_model)?,
            tts: pair(query.tts_provider, query.tts_model)?,
            voice,
            language: parse_language_hint(query.language.as_deref())?,
            locale: session_locale(query.locale.as_deref()),
            vad,
            mode: match query.mode.as_deref().map(str::trim) {
                Some("push_to_talk") => "push_to_talk",
                _ => "hands_free",
            },
        })
    }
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
    let preferences = SessionPreferences::from_query(&query)?;
    let chat = query.chat;
    {
        let context = server.command_context();
        crate::commands::authority::require_flag(
            context.state(),
            &context.deployment_flags(),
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
    let (stt, tts) = conversation_targets(&server, account.id, &preferences).await?;
    // Always resolve the Cascade plans first; the native Talker is attempted
    // only when the client speaks native, asked for hands-free VAD, and has
    // the Live Talker flag. Every native failure drops its session and
    // reservation and falls through to the Cascade plans.
    let native = if preferences.mode == "hands_free"
        && preferences.vad != VadPreference::Off
        && query.voice_protocol.unwrap_or(0) >= 2
        && talker::flag_enabled(&server, neha::flags::FeatureFlag::VoiceLiveTalker, &account)
    {
        talker::plan_native(talker::NativePlanRequest {
            server: &server,
            account: &account,
            chat,
            bot,
            bot_name: &bot_name,
            preferences: &preferences,
        })
        .await
    } else {
        None
    };
    let engine = if native.is_some() {
        "native"
    } else {
        "cascade"
    };
    tracing::info!(
        target: "neha::voice",
        event = "voice.session.open",
        chat_id = %chat,
        bot_id = %bot,
        account_id = %account.id,
        engine,
        dialog_model = native.as_ref().map(|native| native.dialog_model.as_str()),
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
                crate::commands::command_root(serve(SessionSetup {
                    server,
                    socket,
                    credential,
                    account,
                    chat,
                    bot,
                    bot_name,
                    stt,
                    tts,
                    native,
                    mode: preferences.mode,
                    slot,
                    locale: preferences.locale,
                }))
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

/// Resolves the conversation's speech Models: the chosen or automatic
/// transcription and synthesis candidates, or `None` when none is connected
/// and none was chosen.
async fn conversation_targets(
    server: &SpaceServer,
    account: Id,
    preferences: &SessionPreferences,
) -> Result<(Option<SttPlan>, Option<TtsPlan>), ApiError> {
    let (transcribe, synthesize) = conversation_candidates(server, account).await?;
    let stt = match choose_candidate(transcribe, preferences.stt, "") {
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
            let turn_detection = if streaming {
                resolve_turn_detection(preferences.vad, &target.model_name)
            } else {
                None
            };
            Some(SttPlan {
                target,
                streaming,
                fallback,
                language: preferences.language.clone(),
                turn_detection,
            })
        }
        Err(error) if preferences.stt.is_none() && error.code() == ErrorCode::InvalidArgument => {
            None
        }
        Err(error) => return Err(error),
    };
    let tts = match choose_candidate(synthesize, preferences.tts, "") {
        Ok(candidate) => {
            let target = resolve_target(server, &candidate, SpeechRole::Synthesize).await?;
            Some(TtsPlan {
                wire: match streaming_tts_kind(&target.model_name) {
                    Some(_) => TtsWire::Cosyvoice,
                    None => TtsWire::Http,
                },
                target,
                voice: preferences.voice.clone(),
                format: NegotiatedFormat::new(),
            })
        }
        Err(error) if preferences.tts.is_none() && error.code() == ErrorCode::InvalidArgument => {
            None
        }
        Err(error) => return Err(error),
    };
    Ok((stt, tts))
}

/// Resolves upstream voice-activity detection for one streaming transcription
/// Model.
///
/// OpenAI's realtime transcription defaults to semantic VAD (with an explicit
/// server preference kept as server VAD). DashScope Qwen3-ASR Realtime and
/// Deepgram Nova/Flux have only server-side VAD (Flux's turn detection is
/// controlled by its URL EOT settings), so Automatic and Semantic resolve to
/// server VAD for them. The live-only OpenAI names that do not take
/// `turn_detection` resolve to off automatically, and an explicit `off` turns
/// it off for every Model.
fn resolve_turn_detection(preference: VadPreference, model_name: &str) -> Option<SttTurnDetection> {
    let kind = streaming_transcribe_kind(model_name)?;
    let dialect = SttDialect::from(kind);
    if preference == VadPreference::Off {
        return None;
    }
    match dialect {
        // Deepgram Nova/Flux and Qwen expose server-side VAD only; there is no
        // semantic VAD request shape for them.
        SttDialect::DashScopeQwen | SttDialect::DeepgramNova | SttDialect::DeepgramFlux => {
            Some(SttTurnDetection::ServerVad)
        }
        SttDialect::OpenAi => {
            let lower = model_name.trim().to_ascii_lowercase();
            if lower.contains("live-transcribe") || lower.contains("realtime-whisper") {
                return None;
            }
            Some(match preference {
                VadPreference::Server => SttTurnDetection::ServerVad,
                VadPreference::Auto | VadPreference::Semantic | VadPreference::Off => {
                    SttTurnDetection::SemanticVad {
                        eagerness: SttEagerness::Auto,
                    }
                }
            })
        }
    }
}

/// The slot one conversation holds on its Chat; it leaves when this drops.
type SessionSlot = OwnedMutexGuard<()>;

/// Everything one conversation starts with, from the upgraded socket to the
/// Chat's session slot.
struct SessionSetup {
    server: Arc<SpaceServer>,
    socket: WebSocket,
    credential: Credential,
    account: Account,
    chat: Id,
    bot: Id,
    bot_name: String,
    stt: Option<SttPlan>,
    tts: Option<TtsPlan>,
    /// The native Talker already opened before the upgrade, when any.
    native: Option<talker::NativeHandoff>,
    /// The client's starting speaking mode.
    mode: &'static str,
    slot: Arc<StdMutex<Option<SessionSlot>>>,
    locale: Locale,
}

/// Everything one Cascade conversation is built from.
struct ConversationParts {
    server: Arc<SpaceServer>,
    account: Account,
    credential: Credential,
    chat: Id,
    bot: Id,
    bot_name: String,
    stt: Option<SttPlan>,
    tts: Option<TtsPlan>,
    locale: Locale,
    mode: &'static str,
    /// The internal screen-control session a native Talker handed over when it
    /// switched to Cascade, kept until the screen is released or the whole
    /// conversation closes.
    voice_screen_session: Option<String>,
    slot: SessionSlot,
    out: mpsc::Sender<Message>,
    events: mpsc::UnboundedSender<LoopEvent>,
    audio: mpsc::Sender<AudioEvent>,
    epoch: watch::Sender<u64>,
}

/// Builds a Cascade conversation and registers the Chat's voice sink.
///
/// Registering the sink before the conversation hydrates ensures a Run step
/// that starts while the socket opens is not lost. Native never calls this
/// until it switches to Cascade, so a native session has no VoiceSink.
fn new_conversation(parts: ConversationParts) -> Conversation {
    let ConversationParts {
        server,
        account,
        credential,
        chat,
        bot,
        bot_name,
        stt,
        tts,
        locale,
        mode,
        voice_screen_session,
        slot,
        out,
        events,
        audio,
        epoch,
    } = parts;
    let reply_events = events.clone();
    let restart_events = events.clone();
    // The Chat's voice sink: every Run step in this Chat streams its text
    // here, and the registration leaves with the conversation.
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
    Conversation {
        server,
        account,
        credential,
        chat,
        bot,
        bot_name,
        stt,
        tts,
        locale,
        mode,
        voice_screen_session,
        _registration: registration,
        _slot: slot,
        out,
        state: None,
        events,
        audio,
        epoch,
        synthesizing: 0,
        tts_tasks: HashMap::new(),
        aborted_tts: BTreeSet::new(),
        tts_turn: None,
        tts_turn_seqs: BTreeSet::new(),
        tts_pause_pending: false,
        tts_end_pending: false,
        allow_mp3: false,
        tts_format: SpeechAudioFormat::Pcm,
        truncated_speech: false,
        truncated_owner: None,
        stt_fallback: false,
        stt_continuous: false,
        stt_prebuffer: Vec::new(),
        stt_pending_speech: false,
        stt_session: None,
        stt_task: None,
        stt_open_task: None,
        fallback_unreserved: false,
        stt_generation: 0,
        utterance: Utterance::new(),
        finalizing: false,
        spoken: SpokenStream::new(),
        echo_guard: EchoGuard::new(),
        speech: Speech::new(),
        runs: HashMap::new(),
        speak_run: None,
        retired_replies: VecDeque::new(),
        waiting: WaitSet::default(),
        run_outcome: None,
        pending_stops: Vec::new(),
        working_tool: None,
        working_announced: false,
        working_spoken: false,
    }
}

/// The Chat's active Runs a voice conversation may speak for, in record order.
fn active_voice_runs(server: &SpaceServer, chat: Id) -> Vec<Id> {
    let Ok(state) = server.state.read() else {
        return Vec::new();
    };
    let mut runs: Vec<_> = state
        .runs
        .values()
        .filter(|run| run.chat == chat && run.status.is_active())
        .filter(|run| speak_eligible(run.quiet, run.subagent, run.origin))
        .collect();
    runs.sort_by_key(|run| run.seq);
    runs.into_iter().map(|run| run.id).collect()
}

/// The completed reply Messages of `runs`, with their text.
///
/// Reading happens in one state snapshot first and then one Message read per
/// reply, so a caller can compare two snapshots around the VoiceSink
/// registration and tell which reply text the new sink's deltas already cover.
async fn active_run_replies(server: &SpaceServer, chat: Id, runs: &[Id]) -> Vec<(Id, Id, String)> {
    let replies: Vec<(Id, Id)> = {
        let Ok(state) = server.state.read() else {
            return Vec::new();
        };
        runs.iter()
            .filter_map(|run| {
                state
                    .runs
                    .get(run)
                    .and_then(|view| view.reply)
                    .map(|reply| (*run, reply))
            })
            .collect()
    };
    let mut out = Vec::new();
    for (run, reply) in replies {
        let Ok(page) = server
            .store
            .reader()
            .message_page(neha_record::store::read::MessagePageQuery {
                chat,
                thread: None,
                roots_only: false,
                after: None,
                before: None,
                message: Some(reply),
                limit: 1,
            })
            .await
        else {
            continue;
        };
        let Some(message) = page
            .messages
            .into_iter()
            .find(|message| message.id == reply)
        else {
            continue;
        };
        let text = message.text.trim();
        if !text.is_empty() {
            out.push((run, reply, text.to_owned()));
        }
    }
    out
}

/// Decides which completed reply texts the switched Cascade lane must replay.
///
/// `old` is the snapshot read before the VoiceSink registered, `current` the
/// snapshot read after hydration, and `queued_text` the deltas the new sink
/// already queued. A reply recorded before the sink existed has no queued
/// deltas and is replayed once; a reply recorded while the sink was live is
/// covered by its queued deltas and skipped; an older reply followed by a
/// streaming new step replays only the older one.
fn switch_replay_plan(
    runs: &[Id],
    old: &HashMap<Id, (Id, String)>,
    current: &HashMap<Id, (Id, String)>,
    queued_text: &HashMap<Id, String>,
) -> Vec<(Id, String)> {
    let mut replays = Vec::new();
    for run in runs {
        let old = old.get(run);
        let now = current.get(run);
        let streamed = queued_text
            .get(run)
            .map(|text| text.trim())
            .filter(|text| !text.is_empty());
        if let Some(streamed) = streamed {
            if let Some((old_reply, old_text)) = old
                && now.is_none_or(|(new_reply, _)| new_reply != old_reply)
            {
                // An older reply was completed before the sink registered; a
                // newer step is streaming after it.
                replays.push((*run, old_text.clone()));
            }
            if let Some((_, now_text)) = now {
                let now_text = now_text.trim();
                let streamed_covered =
                    streamed.starts_with(now_text) || now_text.starts_with(streamed);
                if !streamed_covered {
                    replays.push((*run, now_text.to_owned()));
                }
            }
        } else if let Some((_, now_text)) = now {
            replays.push((*run, now_text.trim().to_owned()));
        } else if let Some((_, old_text)) = old {
            replays.push((*run, old_text.trim().to_owned()));
        }
    }
    replays
}

/// Releases the Bot's screen control for the listener's "I'm done" request
/// when this account holds live control; never withdraws an unclaimed
/// takeover request.
pub(super) async fn release_screen_control(
    server: &Arc<SpaceServer>,
    account: &Account,
    bot: Id,
) -> bool {
    let context = server.command_context();
    matches!(
        crate::commands::resume_screen(
            &context.workspace_env(),
            context.run_wake(),
            account.id,
            bot
        )
        .await,
        crate::commands::ScreenResumeOutcome::Resumed
    )
}

/// Serves one conversation until either end closes the socket.
async fn serve(setup: SessionSetup) {
    let SessionSetup {
        server,
        socket,
        credential,
        account,
        chat,
        bot,
        bot_name,
        stt,
        tts,
        native,
        mode,
        slot,
        locale,
    } = setup;
    let mut mode = mode;
    let slot = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let Some(slot) = slot else {
        return;
    };
    let started = Instant::now();
    // Subscribe before checking session liveness and server closure so a
    // revocation or shutdown racing the initial checks is never missed.
    let mut revocations = server.revocations.subscribe();
    let mut stopping = server.subscribe_stopping();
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
    let (writer_done, mut writer_done_rx) = oneshot::channel::<()>();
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
    let mut liveness = tokio::time::interval(LIVENESS_INTERVAL);
    liveness.tick().await;
    let mut cascade_slot = Some(slot);
    let mut switch_reason: Option<String> = None;
    let mut switch_client_info: Option<(bool, bool)> = None;
    let mut switch_screen_session: Option<String> = None;
    if let Some(handoff) = native {
        let frame = text_frame(VoiceServerFrame::Ready {
            stt: None,
            tts: None,
            streaming_stt: false,
            tts_wire: None,
            mode: mode.to_owned(),
            server_vad: Some(true),
            engine: Some("native".to_owned()),
            dialog_model: Some(handoff.dialog_model.clone()),
        });
        if out.send(frame).await.is_ok() {
            if let Some(open_slot) = cascade_slot.take() {
                let mut talker = talker::TalkerCoordinator::new(
                    talker::TalkerSetup {
                        server: Arc::clone(&server),
                        account: account.clone(),
                        credential: credential.clone(),
                        chat,
                        bot,
                        locale,
                        slot: open_slot,
                        out: out.clone(),
                    },
                    handoff,
                );
                talker.announce_ready().await;
                match talker
                    .run(talker::TalkerChannels {
                        stream: &mut stream,
                        revocations: &mut revocations,
                        stopping: &mut stopping,
                        liveness: &mut liveness,
                        writer_done: &mut writer_done_rx,
                    })
                    .await
                {
                    talker::TalkerExit::Closed => {}
                    talker::TalkerExit::SwitchToCascade {
                        reason,
                        slot,
                        aec_active,
                        allow_mp3,
                        voice_screen_session,
                    } => {
                        cascade_slot = slot;
                        switch_reason = Some(reason);
                        switch_client_info = Some((aec_active, allow_mp3));
                        switch_screen_session = voice_screen_session;
                    }
                }
            }
        } else {
            // The writer is gone; there is no client to continue for.
            cascade_slot = None;
        }
    }
    if let Some(slot) = cascade_slot {
        if switch_reason.as_deref() == Some("mode_changed") {
            mode = "push_to_talk";
        }
        let switched = switch_reason.take();
        // Read the completed replies BEFORE the VoiceSink registers. A reply
        // recorded before the sink existed has no queued deltas; replaying it
        // after registering cannot double text the new sink also streams.
        let pre_switch_replies = if switched.is_some() {
            let runs = active_voice_runs(&server, chat);
            active_run_replies(&server, chat, &runs).await
        } else {
            Vec::new()
        };
        let mut conversation = new_conversation(ConversationParts {
            server: Arc::clone(&server),
            account,
            credential,
            chat,
            bot,
            bot_name,
            stt,
            tts,
            locale,
            mode,
            voice_screen_session: switch_screen_session.take(),
            slot,
            out: out.clone(),
            events: events.clone(),
            audio,
            epoch,
        });
        if let Some((aec_active, allow_mp3)) = switch_client_info {
            conversation.echo_guard.set_aec_active(aec_active);
            conversation.allow_mp3 = allow_mp3;
        }
        // Subscribe to record events right before hydrating Cascade state so a
        // mid-session switch from Native never replays stale native-era events
        // while still catching any event or `labs_set` disable from here on.
        let mut run_events = server.events.subscribe();
        // A socket can open while the Chat already waits on an Approval,
        // Credential, takeover, or Question. Restore those exact Runs before
        // the client is told the session is ready; if the directory cannot be
        // read, refusing is safer than starting without the wait.
        let state_unavailable = !conversation.hydrate_record_state();
        // Re-check after subscribing to `server.events` so a `labs_set` disable
        // that landed between the HTTP upgrade check and subscription cannot
        // slip past and open a session.
        let feature_disabled = !conversation.voice_realtime_enabled();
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
        if let Some(reason) = switched {
            // The browser is already attached to the native session; signal
            // the engine change first so it resets its playback epoch and VAD
            // state before any Cascade frame arrives.
            let ready = missing.is_none();
            if ready {
                let _ = out
                    .send(text_frame(VoiceServerFrame::EngineChanged {
                        engine: "cascade".to_owned(),
                        reason,
                    }))
                    .await;
                let _ = out
                    .send(text_frame(VoiceServerFrame::TurnDetection {
                        server_vad: conversation
                            .stt
                            .as_ref()
                            .is_some_and(|plan| plan.turn_detection.is_some()),
                    }))
                    .await;
                conversation.announce_hydrated_waits().await;
                if conversation.waiting.is_empty() {
                    conversation.force_state("listening", None).await;
                }
                // Reconcile the pre-sink reply snapshot with the current
                // replies and the deltas the new VoiceSink already queued:
                // replay every reply the deltas do not cover, then apply the
                // queued deltas in their original order. No text is spoken
                // twice and no streaming delta is dropped.
                let current_runs: Vec<Id> = conversation
                    .runs
                    .iter()
                    .filter(|(_, track)| track.eligible && !track.quiet)
                    .map(|(run, _)| *run)
                    .collect();
                let current_replies = active_run_replies(&server, chat, &current_runs).await;
                let mut queued = Vec::new();
                while let Ok(event) = events_rx.try_recv() {
                    queued.push(event);
                }
                let mut queued_text: HashMap<Id, String> = HashMap::new();
                for event in &queued {
                    match event {
                        LoopEvent::Reply(ReplyEvent::Delta(run, text)) => {
                            queued_text
                                .entry(*run)
                                .and_modify(|body| body.push_str(text))
                                .or_insert_with(|| text.clone());
                        }
                        LoopEvent::Reply(ReplyEvent::Restart(run)) => {
                            queued_text.remove(run);
                        }
                        _ => {}
                    }
                }
                let pre: HashMap<Id, (Id, String)> = pre_switch_replies
                    .iter()
                    .map(|(run, reply, text)| (*run, (*reply, text.clone())))
                    .collect();
                let current: HashMap<Id, (Id, String)> = current_replies
                    .iter()
                    .map(|(run, reply, text)| (*run, (*reply, text.clone())))
                    .collect();
                let replays = switch_replay_plan(&current_runs, &pre, &current, &queued_text);
                for (run, text) in replays {
                    conversation
                        .on_loop_event(LoopEvent::Reply(ReplyEvent::Delta(run, text)))
                        .await;
                }
                for event in queued {
                    conversation.on_loop_event(event).await;
                }
                run_loop(
                    &mut conversation,
                    LoopChannels {
                        stream: &mut stream,
                        events_rx: &mut events_rx,
                        audio_rx: &mut audio_rx,
                        revocations: &mut revocations,
                        run_events: &mut run_events,
                        stopping: &mut stopping,
                        liveness: &mut liveness,
                        writer_done: &mut writer_done_rx,
                    },
                )
                .await;
            } else {
                let message = if feature_disabled {
                    "This experimental feature is not enabled."
                } else if state_unavailable {
                    "The conversation state is unavailable. Try again in a moment."
                } else {
                    "The live voice session ended and no speech Model is available; check Models settings."
                };
                let _ = out.send(error_frame("realtime_failed", message)).await;
                let _ = out
                    .send(Message::Close(Some(CloseFrame {
                        code: NORMAL_CLOSE,
                        reason: "the live voice session ended".into(),
                    })))
                    .await;
                log_refused(&server, chat, bot, "realtime_failed", started);
            }
        } else if let Some((code, message)) = missing {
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
            let frame = text_frame(VoiceServerFrame::Ready {
                stt: conversation
                    .stt
                    .as_ref()
                    .map(|plan| plan.target.model_name.clone()),
                tts: conversation
                    .tts
                    .as_ref()
                    .map(|plan| plan.target.model_name.clone()),
                streaming_stt: conversation.stt.as_ref().is_some_and(|plan| plan.streaming),
                tts_wire: conversation
                    .tts
                    .as_ref()
                    .map(|plan| plan.wire.as_str().to_owned()),
                mode: conversation.mode.to_owned(),
                server_vad: Some(
                    conversation
                        .stt
                        .as_ref()
                        .is_some_and(|plan| plan.turn_detection.is_some()),
                ),
                engine: Some("cascade".to_owned()),
                dialog_model: None,
            });
            if out.send(frame).await.is_ok() {
                conversation.announce_hydrated_waits().await;
                run_loop(
                    &mut conversation,
                    LoopChannels {
                        stream: &mut stream,
                        events_rx: &mut events_rx,
                        audio_rx: &mut audio_rx,
                        revocations: &mut revocations,
                        run_events: &mut run_events,
                        stopping: &mut stopping,
                        liveness: &mut liveness,
                        writer_done: &mut writer_done_rx,
                    },
                )
                .await;
            }
        }
        conversation.close_voice_screen_control().await;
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
    drop(events);
    drop(out);
    let _ = writer.await;
}

/// The socket and the channels one conversation loop reads.
struct LoopChannels<'a> {
    stream: &'a mut futures_util::stream::SplitStream<WebSocket>,
    events_rx: &'a mut mpsc::UnboundedReceiver<LoopEvent>,
    audio_rx: &'a mut mpsc::Receiver<AudioEvent>,
    revocations: &'a mut tokio::sync::broadcast::Receiver<Id>,
    run_events: &'a mut tokio::sync::broadcast::Receiver<Arc<Event>>,
    stopping: &'a mut tokio::sync::broadcast::Receiver<()>,
    liveness: &'a mut tokio::time::Interval,
    writer_done: &'a mut oneshot::Receiver<()>,
}

/// The conversation loop: each turn is driven by whichever side spoke,
/// finished, or timed out first.
async fn run_loop(conversation: &mut Conversation, channels: LoopChannels<'_>) {
    let LoopChannels {
        stream,
        events_rx,
        audio_rx,
        revocations,
        run_events,
        stopping,
        liveness,
        writer_done,
    } = channels;
    let far_ahead = Duration::from_secs(3600);
    let mut working = Box::pin(tokio::time::sleep(far_ahead));
    let mut finalize = Box::pin(tokio::time::sleep(far_ahead));
    let (mut working_armed, mut finalize_armed) = (false, false);
    // The continuous transcription stream's own deadlines: a speech-stop tail
    // window and its periodic quota renewal.
    let mut stt_timer = Box::pin(tokio::time::sleep(far_ahead));
    let mut stt_deadline: Option<Instant> = None;
    #[cfg(any(test, feature = "test-support"))]
    let mut held_record_events: VecDeque<Arc<Event>> = VecDeque::new();
    #[cfg(any(test, feature = "test-support"))]
    let voice_sessions = Arc::clone(&conversation.server.plane.voice);
    loop {
        if conversation.server.is_closed() {
            break;
        }
        #[cfg(any(test, feature = "test-support"))]
        let hold_released = voice_sessions.record_events_notify().notified();
        #[cfg(any(test, feature = "test-support"))]
        tokio::pin!(hold_released);
        #[cfg(any(test, feature = "test-support"))]
        if !held_record_events.is_empty() {
            // Register the waiter before checking the hold flag so a release
            // racing between this check and `select!` wakes the loop right away
            // instead of waiting for the 30-second liveness tick.
            hold_released.as_mut().enable();
            if !voice_sessions.record_events_held_for_test(conversation.chat)
                && let Some(event) = held_record_events.pop_front()
            {
                voice_sessions.set_held_record_events_count_for_test(
                    conversation.chat,
                    held_record_events.len(),
                );
                conversation.on_record_event(event).await;
                continue;
            }
        }
        sync_timer(
            &mut working,
            &mut working_armed,
            conversation.working_wanted(),
            conversation.server.plane.voice.working_delay(WORKING_AFTER),
            far_ahead,
        );
        sync_timer(
            &mut finalize,
            &mut finalize_armed,
            conversation.finalizing,
            FINAL_WAIT,
            far_ahead,
        );
        let deadline = conversation.stt_timer_deadline();
        if deadline != stt_deadline {
            stt_timer.as_mut().reset(
                deadline
                    .map(tokio::time::Instant::from_std)
                    .unwrap_or_else(|| tokio::time::Instant::now() + far_ahead),
            );
            stt_deadline = deadline;
        }
        tokio::select! {
            biased;
            _ = stopping.recv() => break,
            _ = &mut *writer_done => break,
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
                    if voice_sessions.record_events_held_for_test(conversation.chat) {
                        held_record_events.push_back(event);
                        voice_sessions.set_held_record_events_count_for_test(
                            conversation.chat,
                            held_record_events.len(),
                        );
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
            () = &mut working, if conversation.working_wanted() => {
                conversation.on_working_timer().await;
            }
            () = &mut finalize, if conversation.finalizing => {
                conversation.on_finalize_deadline().await;
            }
            () = &mut stt_timer, if stt_deadline.is_some() => {
                // Force the next loop turn to re-arm the sleep from the
                // deadline the handler leaves behind, so a completed timer
                // can never fire again without a fresh deadline.
                stt_deadline = None;
                conversation.on_stt_timer().await;
            }
            #[cfg(any(test, feature = "test-support"))]
            () = &mut hold_released, if !held_record_events.is_empty() => {}
        }
    }
    conversation.on_stt_closed().await;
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
fn text_frame(frame: VoiceServerFrame) -> Message {
    Message::Text(
        serde_json::to_string(&frame)
            .expect("a voice server frame serializes")
            .into(),
    )
}

/// Builds one error frame.
fn error_frame(code: &str, message: &str) -> Message {
    text_frame(VoiceServerFrame::Error {
        code: code.to_owned(),
        message: message.to_owned(),
        utterance: None,
        start_refused: None,
    })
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

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{
        Locale, VadPreference, resolve_turn_detection, session_locale, switch_replay_plan,
    };
    use neha::id::Id;
    use neha_model_client::{SttEagerness, SttTurnDetection};

    #[test]
    fn turn_detection_resolves_by_provider_model_and_preference() {
        let semantic = Some(SttTurnDetection::SemanticVad {
            eagerness: SttEagerness::Auto,
        });
        assert_eq!(
            resolve_turn_detection(VadPreference::Auto, "gpt-4o-transcribe"),
            semantic
        );
        assert_eq!(
            resolve_turn_detection(VadPreference::Semantic, "gpt-4o-transcribe"),
            semantic
        );
        assert_eq!(
            resolve_turn_detection(VadPreference::Server, "gpt-4o-transcribe"),
            Some(SttTurnDetection::ServerVad)
        );
        assert_eq!(
            resolve_turn_detection(VadPreference::Auto, "qwen3-asr-flash-realtime"),
            Some(SttTurnDetection::ServerVad)
        );
        assert_eq!(
            resolve_turn_detection(VadPreference::Semantic, "qwen3-asr-flash-realtime"),
            Some(SttTurnDetection::ServerVad)
        );
        // Deepgram Nova has no semantic VAD mode, so Automatic, Semantic and
        // Server all resolve to server VAD; an explicit Off still disables it.
        for name in [
            "nova-3",
            "nova-2",
            "NOVA-3",
            "deepgram/nova-3-2026-01-01",
            "nova-3-general",
        ] {
            for preference in [
                VadPreference::Auto,
                VadPreference::Semantic,
                VadPreference::Server,
            ] {
                assert_eq!(
                    resolve_turn_detection(preference, name),
                    Some(SttTurnDetection::ServerVad),
                    "{preference:?} on {name:?}"
                );
            }
            assert_eq!(
                resolve_turn_detection(VadPreference::Off, name),
                None,
                "Off on {name:?}"
            );
        }
        // Deepgram Flux uses its own v2 turn controls but still resolves to
        // server VAD for Automatic/Semantic/Server; Off selects manual
        // ForceEndTurn. Flux TTS voices are not streaming STT Models.
        for name in [
            "flux-general-en",
            "flux-general-multi",
            "FLUX-GENERAL-EN",
            "deepgram/flux-general-multi",
            "flux-general-en-v1",
        ] {
            for preference in [
                VadPreference::Auto,
                VadPreference::Semantic,
                VadPreference::Server,
            ] {
                assert_eq!(
                    resolve_turn_detection(preference, name),
                    Some(SttTurnDetection::ServerVad),
                    "{preference:?} on {name:?}"
                );
            }
            assert_eq!(
                resolve_turn_detection(VadPreference::Off, name),
                None,
                "Off on {name:?}"
            );
        }
        for name in ["flux-tts", "flux-1-aura-en"] {
            assert_eq!(
                resolve_turn_detection(VadPreference::Auto, name),
                None,
                "Flux TTS {name:?} is not a streaming transcriber"
            );
        }
        assert_eq!(
            resolve_turn_detection(VadPreference::Off, "gpt-4o-transcribe"),
            None
        );
        assert_eq!(
            resolve_turn_detection(VadPreference::Auto, "gpt-live-transcribe"),
            None
        );
        assert_eq!(
            resolve_turn_detection(VadPreference::Server, "gpt-live-transcribe"),
            None
        );
        assert_eq!(
            resolve_turn_detection(VadPreference::Auto, "whisper-1"),
            None
        );
    }

    #[test]
    fn the_session_locale_parses_tags_and_falls_back_to_english() {
        assert_eq!(session_locale(Some("zh-CN")), Locale::Chinese);
        assert_eq!(session_locale(Some(" zh_hans ")), Locale::Chinese);
        assert_eq!(session_locale(Some("ZH")), Locale::Chinese);
        assert_eq!(session_locale(Some("en-US")), Locale::English);
        assert_eq!(session_locale(Some("fr")), Locale::English);

        let too_long = "z".repeat(64);
        for invalid in [
            None,
            Some(""),
            Some("   "),
            Some("z"),
            Some("zh!"),
            Some("zh CN"),
            Some("中文"),
            Some(too_long.as_str()),
        ] {
            assert_eq!(
                session_locale(invalid),
                Locale::English,
                "{invalid:?} falls back to English"
            );
        }
    }

    #[test]
    fn a_reply_recorded_before_the_sink_registers_is_replayed_once() {
        let run = Id::new();
        let reply = Id::new();
        let old = HashMap::from([(run, (reply, "Step one.".to_owned()))]);
        let current = old.clone();
        assert_eq!(
            switch_replay_plan(&[run], &old, &current, &HashMap::new()),
            vec![(run, "Step one.".to_owned())]
        );
    }

    #[test]
    fn a_reply_covered_by_the_new_sink_deltas_is_not_replayed_again() {
        let run = Id::new();
        let previous = Id::new();
        let latest = Id::new();
        let old = HashMap::from([(run, (previous, "Step one.".to_owned()))]);
        let current = HashMap::from([(run, (latest, "Step two.".to_owned()))]);
        let streamed = HashMap::from([(run, "Step two.".to_owned())]);
        // The completed Step two came from deltas the new sink already
        // queued; only the older Step one needs a replay.
        assert_eq!(
            switch_replay_plan(&[run], &old, &current, &streamed),
            vec![(run, "Step one.".to_owned())]
        );
        assert!(
            switch_replay_plan(&[run], &HashMap::new(), &current, &streamed).is_empty(),
            "a reply rebuilt entirely from queued deltas is not spoken twice"
        );
    }

    #[test]
    fn an_older_reply_before_a_streaming_step_is_replayed_once() {
        let run = Id::new();
        let reply = Id::new();
        let old = HashMap::from([(run, (reply, "Step one.".to_owned()))]);
        let current = old.clone();
        let streamed = HashMap::from([(run, "Step two.".to_owned())]);
        assert_eq!(
            switch_replay_plan(&[run], &old, &current, &streamed),
            vec![(run, "Step one.".to_owned())]
        );
    }

    #[test]
    fn a_reply_the_queued_deltas_do_not_cover_is_still_replayed() {
        let run = Id::new();
        let reply = Id::new();
        let current = HashMap::from([(run, (reply, "Step two.".to_owned()))]);
        let streamed = HashMap::from([(run, "Later step.".to_owned())]);
        assert_eq!(
            switch_replay_plan(&[run], &HashMap::new(), &current, &streamed),
            vec![(run, "Step two.".to_owned())]
        );
        let partial = HashMap::from([(run, "Step ".to_owned())]);
        assert!(
            switch_replay_plan(&[run], &HashMap::new(), &current, &partial).is_empty(),
            "a partially streamed reply is already being spoken by the sink"
        );
    }
}
