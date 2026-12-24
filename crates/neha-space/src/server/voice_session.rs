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
use neha::record::{Event, EventKind, InFlightMode, RunOrigin, RunStatus};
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

mod conversation;
mod sentence;
mod state;
mod stt;
mod tts;

// The parts the submodules share with each other.
use self::conversation::Conversation;
#[allow(unused_imports)]
pub(crate) use self::sentence::SentenceSplitter;
use self::state::{
    AudioEvent, ClientFrame, Head, LoopEvent, ReplyEvent, RunTrack, Speech, Utterance, WaitEntry,
    WaitSet, Waiting, read_chat_state, speak_eligible, voice_decision, waiting_run, wav,
};
use self::stt::SttPlan;
use self::tts::{Synthesis, TtsFailure, TtsPlan, TtsWire, retire_synthesis, spawn_synthesis};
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

/// Resets [`WORKING_DELAY_FOR_TEST`] when dropped so a panicking test cannot
/// leak a shortened announce delay into the process.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub struct WorkingDelayGuard;

#[cfg(any(test, feature = "test-support"))]
impl Drop for WorkingDelayGuard {
    fn drop(&mut self) {
        *WORKING_DELAY_FOR_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// Shortens the wait before a running tool is announced, for a test that
/// holds an action open; dropping the returned guard restores the real wait.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn set_working_delay_for_test(delay: Duration) -> WorkingDelayGuard {
    *WORKING_DELAY_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        (delay != Duration::ZERO).then_some(delay);
    WorkingDelayGuard
}

#[cfg(any(test, feature = "test-support"))]
static HOLD_RECORD_EVENTS_FOR_TEST: StdMutex<Option<Id>> = StdMutex::new(None);
#[cfg(any(test, feature = "test-support"))]
static HELD_RECORD_EVENTS_FOR_TEST: StdMutex<usize> = StdMutex::new(0);
#[cfg(any(test, feature = "test-support"))]
static HOLD_RECORD_EVENTS_NOTIFY: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Releases [`HOLD_RECORD_EVENTS_FOR_TEST`] when dropped so a panicking test
/// cannot leave Run record events wedged.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub struct RecordEventsHoldGuard;

#[cfg(any(test, feature = "test-support"))]
impl Drop for RecordEventsHoldGuard {
    fn drop(&mut self) {
        *HOLD_RECORD_EVENTS_FOR_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        HOLD_RECORD_EVENTS_NOTIFY.notify_waiters();
    }
}

/// Holds the Run record events of one Chat's conversation before they are
/// applied locally, so a test can put projected state ahead of the event
/// queue and exercise the decision-time synchronization. Dropping the guard
/// releases the hold.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn hold_record_events_for_test(chat: Id) -> RecordEventsHoldGuard {
    *HOLD_RECORD_EVENTS_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(chat);
    *HELD_RECORD_EVENTS_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = 0;
    HOLD_RECORD_EVENTS_NOTIFY.notify_waiters();
    RecordEventsHoldGuard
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
                    slot,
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
    slot: Arc<StdMutex<Option<SessionSlot>>>,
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
        slot,
    } = setup;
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
                LoopChannels {
                    stream: &mut stream,
                    events_rx: &mut events_rx,
                    audio_rx: &mut audio_rx,
                    revocations: &mut revocations,
                    run_events: &mut run_events,
                    stopping: &mut stopping,
                    liveness: &mut liveness,
                    writer_done: writer_done_rx,
                },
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

/// The socket and the channels one conversation loop reads.
struct LoopChannels<'a> {
    stream: &'a mut futures_util::stream::SplitStream<WebSocket>,
    events_rx: &'a mut mpsc::UnboundedReceiver<LoopEvent>,
    audio_rx: &'a mut mpsc::Receiver<AudioEvent>,
    revocations: &'a mut tokio::sync::broadcast::Receiver<Id>,
    run_events: &'a mut tokio::sync::broadcast::Receiver<Event>,
    stopping: &'a mut tokio::sync::broadcast::Receiver<()>,
    liveness: &'a mut tokio::time::Interval,
    writer_done: oneshot::Receiver<()>,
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
        mut writer_done,
    } = channels;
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
        let hold_released = HOLD_RECORD_EVENTS_NOTIFY.notified();
        #[cfg(any(test, feature = "test-support"))]
        tokio::pin!(hold_released);
        #[cfg(any(test, feature = "test-support"))]
        if !held_record_events.is_empty() {
            // Register the waiter before checking the hold flag so a release
            // racing between this check and `select!` wakes the loop right away
            // instead of waiting for the 30-second liveness tick.
            hold_released.as_mut().enable();
            if !record_events_held_for_test(conversation.chat)
                && let Some(event) = held_record_events.pop_front()
            {
                *HELD_RECORD_EVENTS_FOR_TEST
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = held_record_events.len();
                conversation.on_record_event(event).await;
                continue;
            }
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
            #[cfg(any(test, feature = "test-support"))]
            () = &mut hold_released, if !held_record_events.is_empty() => {}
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
