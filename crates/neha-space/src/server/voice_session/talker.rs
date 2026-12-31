//! The native full-duplex Talker: one OpenAI Realtime or Qwen-Omni session
//! behind the browser's voice socket.
//!
//! The Talker is the listener's live voice. It answers small talk itself and
//! delegates real work through one closed tool, `delegate_to_bot`, which
//! writes the User Message through the ordinary `MessageSend` path (with the
//! voice safety guard) and starts the Bot's Run. Record events flow back
//! through [`RecordTail`]: waits are briefed and never decided by voice, and
//! a finished Run's reply is injected as a bounded conclusion for the Talker
//! to report. Small talk is recorded once per turn through
//! `record_small_talk` with no Run; an interrupted item's unplayed words are
//! never recorded.
//!
//! Native uses no STT, no TTS, and no VoiceSink. When native becomes
//! unavailable, the feature turns off, or the client switches mode, the
//! coordinator returns [`TalkerExit::SwitchToCascade`] and the common socket
//! handler continues with the Cascade conversation on the same socket.

mod billing;
mod events;
mod handoff;
mod inspect;
mod state;
mod tools;

use neha::flags::FeatureFlag;
use neha::id::Id;
use neha::surface::CommandCall;
use neha_model_client::speech::realtime_dialog::RealtimeDialogSession;
use serde_json::Value;

use super::record_tail::{RecordTail, ScreenControlState};
use super::*;

use billing::BillingLedger;
pub(super) use handoff::{NativeHandoff, NativePlanRequest, flag_enabled, plan_native};
use inspect::InspectState;
use state::{OutputTracker, ResponseTracker, SessionLifecycle, Turn};
use tools::{SCREEN_CONTROL_CONTEXT, ToolCache};

#[cfg(test)]
use billing::{
    INITIAL_OUTPUT_TOKENS, OUTPUT_BYTES_PER_MS, estimated_output_audio_tokens,
    output_tokens_per_second, renewal_estimate, renewal_estimate_with_image,
};
#[cfg(test)]
use handoff::{adapter_voice, talker_tools};
#[cfg(test)]
use inspect::inspect_tool_enabled;
#[cfg(test)]
use tools::{CachedScreenImage, CachedToolResult, ToolLookup};

/// How long a reservation lasts before it is renewed.
const RENEW_INTERVAL: Duration = Duration::from_secs(60);
/// How often deployment flag rules are re-read during a native session.
const FLAG_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The native Talker's coordinator, one per open socket.
pub(super) struct TalkerCoordinator {
    server: Arc<SpaceServer>,
    account: Account,
    credential: Credential,
    chat: Id,
    bot: Id,
    locale: Locale,
    /// The Chat's session slot; moved to the Cascade conversation on switch.
    slot: Option<SessionSlot>,
    out: mpsc::Sender<Message>,
    session: Box<dyn RealtimeDialogSession>,
    target: Target,
    /// Quota reservation, usage meter, and audio/image byte accounting.
    billing: BillingLedger,
    record_tail: RecordTail,
    /// The event-bus subscription taken before the record cursor was read.
    record_events: tokio::sync::broadcast::Receiver<Arc<Event>>,
    /// The followed Runs and screen waits, kept in step with Record events.
    runs: HashMap<Id, RunTrack>,
    waits: WaitSet,
    /// Assistant output items, sequence numbers, and playback watermarks.
    outputs: OutputTracker,
    /// The last state frame sent.
    state: Option<&'static str>,
    /// The tool of a followed Run that is still running.
    working_tool: Option<String>,
    /// The current user turn's bookkeeping.
    turn: Option<Turn>,
    /// Completed turns whose final transcript is still on its way, in order.
    pending_turns: VecDeque<Turn>,
    /// The unfinished transcript of the user utterance in progress.
    input_text: String,
    /// The input item the partial transcript belongs to.
    input_item: Option<String>,
    /// Provider response and spoken-injection state machine.
    responses: ResponseTracker,
    /// Session lifecycle (`Active`, `Switching`, or `Closing`).
    lifecycle: SessionLifecycle,
    /// Whether the browser reported an active echo reference, preserved across
    /// a switch to Cascade.
    aec_active: bool,
    /// Whether the browser reported MP3 playback support, preserved across a
    /// switch to Cascade.
    allow_mp3: bool,
    /// The listener's Screen-control state, kept in step with the record.
    screen_control: ScreenControlState,
    /// The bounded tool-result cache by provider call id.
    tool_cache: ToolCache,
    /// Screen inspection capability, in-flight task, cooldown, and channel.
    inspect: InspectState,
}

/// What one native run ends with.
pub(super) enum TalkerExit {
    /// Close the socket.
    Closed,
    /// Continue the same socket with the Cascade conversation.
    SwitchToCascade {
        reason: String,
        slot: Option<SessionSlot>,
        aec_active: bool,
        allow_mp3: bool,
        /// The paused Screen-control session handed to Cascade so it is not
        /// closed (and its lease not expired) by the engine switch.
        voice_screen_session: Option<String>,
    },
}

/// The common socket channels one native run reads.
pub(super) struct TalkerChannels<'a> {
    pub(super) stream: &'a mut futures_util::stream::SplitStream<WebSocket>,
    pub(super) revocations: &'a mut tokio::sync::broadcast::Receiver<Id>,
    pub(super) stopping: &'a mut tokio::sync::broadcast::Receiver<()>,
    pub(super) liveness: &'a mut ClockInterval,
    pub(super) writer_done: &'a mut oneshot::Receiver<()>,
}

/// The setup one native coordinator needs from its socket.
pub(super) struct TalkerSetup {
    pub(super) server: Arc<SpaceServer>,
    pub(super) account: Account,
    pub(super) credential: Credential,
    pub(super) chat: Id,
    pub(super) bot: Id,
    pub(super) locale: Locale,
    pub(super) slot: SessionSlot,
    pub(super) out: mpsc::Sender<Message>,
}

impl TalkerCoordinator {
    /// Builds the coordinator from its pre-upgrade handoff.
    pub(super) fn new(setup: TalkerSetup, handoff: NativeHandoff) -> Self {
        let NativeHandoff {
            session,
            target,
            meter,
            reservation,
            dialog_model: _,
            cursor,
            record_events,
            runs,
            waits,
            inspect_enabled,
            screen_control,
        } = handoff;
        let mut record_tail = RecordTail::new(
            Arc::clone(&setup.server),
            setup.chat,
            setup.bot,
            setup.account.id,
            cursor,
        );
        record_tail.track_runs(runs.keys().copied());
        Self {
            server: setup.server,
            account: setup.account,
            credential: setup.credential,
            chat: setup.chat,
            bot: setup.bot,
            locale: setup.locale,
            slot: Some(setup.slot),
            out: setup.out,
            session,
            target,
            billing: BillingLedger::new(meter, reservation),
            record_tail,
            record_events,
            runs,
            waits,
            outputs: OutputTracker::default(),
            state: None,
            working_tool: None,
            turn: None,
            pending_turns: VecDeque::new(),
            input_text: String::new(),
            input_item: None,
            responses: ResponseTracker::default(),
            lifecycle: SessionLifecycle::Active,
            aec_active: false,
            allow_mp3: false,
            screen_control,
            tool_cache: ToolCache::default(),
            inspect: InspectState::new(inspect_enabled),
        }
    }

    /// Tells the listener what the hydrated waits are and that the Talker is
    /// listening. Called once after the native `ready` frame.
    pub(super) async fn announce_ready(&mut self) {
        if self.screen_control.controlled {
            self.send_frame(VoiceServerFrame::ScreenControl {
                controlled: true,
                open_screen: false,
            })
            .await;
            self.inject(SCREEN_CONTROL_CONTEXT.to_owned(), false);
        }
        if !self.waits.is_empty() {
            let frames: Vec<VoiceServerFrame> =
                self.waits.entries.values().map(WaitEntry::frame).collect();
            for frame in frames {
                self.send(text_frame(frame)).await;
            }
            self.force_state("waiting", None).await;
        } else {
            self.force_state("listening", None).await;
        }
    }

    /// Runs the native loop until the socket ends or the conversation must
    /// switch to Cascade.
    pub(super) async fn run(mut self, channels: TalkerChannels<'_>) -> TalkerExit {
        let TalkerChannels {
            stream,
            revocations,
            stopping,
            liveness,
            writer_done,
        } = channels;
        // The subscription was taken before the record cursor, so a wait or
        // Run event between the pre-upgrade plan and this task is paged now.
        if let Some(exit) = self.pump_tail().await {
            return self.finish(exit).await;
        }
        let clock = Arc::clone(self.server.plane.clock());
        let mut renew = ClockInterval::new(Arc::clone(&clock), RENEW_INTERVAL);
        let mut flag_poll = ClockInterval::new(clock, FLAG_POLL_INTERVAL);
        loop {
            if self.server.is_closed() {
                return self.finish_closed().await;
            }
            tokio::select! {
                biased;
                _ = stopping.recv() => return self.finish_closed().await,
                _ = &mut *writer_done => return self.finish_closed().await,
                revoked = revocations.recv() => {
                    if revocation_ends(&self.server, self.account.id, &self.credential, revoked).await {
                        return self.finish_closed().await;
                    }
                }
                _ = liveness.tick() => {
                    if !self.session_is_live().await {
                        return self.finish_closed().await;
                    }
                }
                _ = renew.tick() => {
                    if !self.billing.renew_reservation(self.chat, &self.target).await {
                        return self.switch_to_cascade("unavailable").await;
                    }
                }
                _ = flag_poll.tick() => {
                    if !flag_enabled(&self.server, FeatureFlag::VoiceRealtime, &self.account) {
                        return self.finish_closed().await;
                    }
                    if !flag_enabled(&self.server, FeatureFlag::VoiceLiveTalker, &self.account) {
                        return self.switch_to_cascade("feature_disabled").await;
                    }
                }
                event = self.session.events().recv() => match event {
                    Some(event) => {
                        if let Some(exit) = self.on_event(event).await {
                            return self.finish(exit).await;
                        }
                    }
                    None => return self.switch_to_cascade("unavailable").await,
                },
                completion = self.inspect.recv_completion() => {
                    if let Some(completion) = completion {
                        self.on_inspect_completion(completion).await;
                    }
                },
                wake = self.record_events.recv() => {
                    let wakeup = match wake {
                        Ok(_) => true,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return self.finish_closed().await,
                    };
                    if wakeup && let Some(exit) = self.pump_tail().await {
                        return self.finish(exit).await;
                    }
                },
                message = stream.next() => match message {
                    Some(Ok(Message::Text(text))) => {
                        if let Some(exit) = self.on_client_text(text.as_str()).await {
                            return self.finish(exit).await;
                        }
                    }
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Some(exit) = self.on_client_audio(&bytes).await {
                            return self.finish(exit).await;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => return self.finish_closed().await,
                    Some(Err(_)) => return self.finish_closed().await,
                    Some(Ok(_)) => {}
                },
            }
        }
    }

    /// Completes one internal exit (a switch or close) that already did its
    /// cleanup before returning.
    async fn finish(&mut self, exit: TalkerExit) -> TalkerExit {
        match exit {
            TalkerExit::SwitchToCascade { .. } => exit,
            TalkerExit::Closed => self.finish_closed().await,
        }
    }

    /// Whether the signed-in session is still live and the voice feature is
    /// still enabled.
    async fn session_is_live(&mut self) -> bool {
        self.server
            .session_is_live_with_source(self.account.id, &self.credential)
            .await
            .unwrap_or(false)
            && flag_enabled(&self.server, FeatureFlag::VoiceRealtime, &self.account)
    }

    /// Closes the native session and the socket.
    ///
    /// A turn whose User transcript was already final but whose response never
    /// completed is still recorded under the same interrupted policy as a
    /// barge-in or an engine switch: the final User words are not lost, no
    /// unplayed assistant text is invented, and a delegated turn is not
    /// written twice.
    async fn finish_closed(&mut self) -> TalkerExit {
        if self.lifecycle.begin_close() {
            self.abort_inspect();
            self.interrupt_current().await;
            self.finish_turns_on_exit().await;
            self.billing
                .settle_on_exit(
                    self.session.as_mut(),
                    &self.target,
                    self.server.plane.clock().as_ref(),
                )
                .await;
            self.close_voice_screen_control().await;
            self.session.close();
        }
        TalkerExit::Closed
    }

    /// Stops native input, flushes committable small talk, closes the native
    /// session, and hands the slot back for the Cascade conversation.
    async fn switch_to_cascade(&mut self, reason: &'static str) -> TalkerExit {
        if self.lifecycle.begin_switch() {
            self.abort_inspect();
            self.interrupt_current().await;
            self.finish_turns_on_exit().await;
            self.billing
                .settle_on_exit(
                    self.session.as_mut(),
                    &self.target,
                    self.server.plane.clock().as_ref(),
                )
                .await;
            self.session.close();
        }
        // Hand the paused Screen-control session to the Cascade conversation;
        // only the whole voice session closing releases it.
        let voice_screen_session = self.screen_control.voice_session.take();
        TalkerExit::SwitchToCascade {
            reason: reason.to_owned(),
            slot: self.slot.take(),
            aec_active: self.aec_active,
            allow_mp3: self.allow_mp3,
            voice_screen_session,
        }
    }

    /// Sets the visible state after a completed response or Run.
    ///
    /// `done_first` ends a normal reply with `done` before listening, so the
    /// client keeps rendering the locally buffered tail; a barge-in settles
    /// without `done` so the client drops the interrupted audio.
    async fn settle(&mut self, done_first: bool) {
        if !self.waits.is_empty() {
            self.set_state("waiting", None).await;
            return;
        }
        if !self.has_active_main_run() {
            self.working_tool = None;
        }
        if let Some(tool) = self.working_tool.clone() {
            self.set_state("working", Some(tool)).await;
            return;
        }
        if self.has_active_main_run() || self.responses.is_active() {
            self.set_state("thinking", None).await;
            return;
        }
        if done_first {
            self.send(text_frame(VoiceServerFrame::Done)).await;
        }
        self.set_state("listening", None).await;
        if self.outputs.current_output().is_none() {
            self.prune_outputs();
        }
    }

    /// Sends one frame; a closed writer ends the conversation on its own.
    async fn send(&mut self, frame: Message) -> bool {
        self.out.send(frame).await.is_ok()
    }

    /// Sends one JSON frame.
    async fn send_frame(&mut self, frame: VoiceServerFrame) -> bool {
        self.send(text_frame(frame)).await
    }

    /// Tells the listener the conversation's state, when it changed.
    async fn set_state(&mut self, state: &'static str, detail: Option<String>) {
        if self.state == Some(state) && detail.is_none() {
            return;
        }
        self.force_state(state, detail).await;
    }

    /// Tells the listener the state even when it did not change.
    async fn force_state(&mut self, state: &'static str, detail: Option<String>) {
        self.state = Some(state);
        self.send_frame(VoiceServerFrame::State {
            state: state.to_owned(),
            detail,
        })
        .await;
    }

    /// Sends one error frame, logging only its code.
    async fn error(&mut self, code: &str, message: &str) {
        tracing::warn!(
            target: "neha::voice",
            event = "voice.native.error",
            chat_id = %self.chat,
            code,
            "the native voice conversation reported an error"
        );
        self.send_frame(VoiceServerFrame::Error {
            code: code.to_owned(),
            message: message.to_owned(),
            utterance: None,
            start_refused: None,
        })
        .await;
    }

    /// Handles one client text frame.
    async fn on_client_text(&mut self, text: &str) -> Option<TalkerExit> {
        let value: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(_) => {
                self.error("bad_request", "the voice frame is not valid JSON")
                    .await;
                return None;
            }
        };
        let frame: VoiceClientFrame = match serde_json::from_value(value) {
            Ok(frame) => frame,
            Err(_) => {
                self.error("bad_request", "the voice frame is not understood")
                    .await;
                return None;
            }
        };
        match frame {
            VoiceClientFrame::Start { mode } => {
                if mode.as_deref() == Some("push_to_talk") {
                    return Some(self.switch_to_cascade("mode_changed").await);
                }
            }
            VoiceClientFrame::Stop => {
                // Native hands-free audio flows under the Provider's VAD; a
                // manual stop does not end an utterance.
            }
            VoiceClientFrame::Cancel => {
                self.barge(None).await;
            }
            VoiceClientFrame::BargeIn => {
                self.barge(None).await;
            }
            VoiceClientFrame::BargeInAt { seq, played_ms } => {
                self.barge(Some((seq, played_ms))).await;
            }
            VoiceClientFrame::Playback { seq, played_ms } => {
                if self.outputs.record_playback(seq, played_ms) && !self.responses.is_active() {
                    self.prune_outputs();
                }
            }
            VoiceClientFrame::StopWork => {
                self.stop_work().await;
            }
            VoiceClientFrame::ReleaseScreenControl => {
                self.release_screen_control().await;
            }
            VoiceClientFrame::Mode { mode } => {
                if mode.as_deref() == Some("push_to_talk") {
                    return Some(self.switch_to_cascade("mode_changed").await);
                }
            }
            VoiceClientFrame::ClientInfo {
                aec_active,
                audio_formats,
            } => {
                self.aec_active = aec_active;
                self.allow_mp3 = audio_formats
                    .as_deref()
                    .is_some_and(|formats| formats.iter().any(|format| format == "mp3"));
            }
            VoiceClientFrame::Ping => {
                self.send_frame(VoiceServerFrame::Pong).await;
            }
        }
        None
    }

    /// Handles one microphone audio frame.
    async fn on_client_audio(&mut self, bytes: &[u8]) -> Option<TalkerExit> {
        if !self.lifecycle.accepts_input() {
            return None;
        }
        if bytes.len() > MAX_AUDIO_FRAME_BYTES {
            self.error("bad_request", "an audio frame is larger than 64 KiB")
                .await;
            return None;
        }
        self.billing
            .record_input_audio(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        if !self.session.send_pcm16(bytes) {
            tracing::warn!(
                target: "neha::voice",
                event = "voice.native.input_backpressure",
                chat_id = %self.chat,
                "the native voice input queue is full or closed; falling back to cascade"
            );
            return Some(self.switch_to_cascade("unavailable").await);
        }
        None
    }

    /// Stops the Bot's playback on the older `barge_in` frame or on an
    /// interrupt without a played watermark.
    async fn barge(&mut self, at: Option<(u32, u64)>) {
        self.cancel_inspect_flight();
        if let Some((seq, played_ms)) = at {
            self.outputs.record_barge_watermark(seq, played_ms);
            match self.outputs.item_id_for_seq(seq) {
                Some(item_id) => self.truncate_item(&item_id, played_ms).await,
                None => self.cancel_active_response(),
            }
        } else {
            self.interrupt_current().await;
        }
        self.stash_current_turn().await;
        let state = if self.waits.is_empty() {
            "listening"
        } else {
            "waiting"
        };
        self.force_state(state, None).await;
    }

    /// Stops every active non-quiet Run on an explicit `stop_work`.
    async fn stop_work(&mut self) {
        self.cancel_inspect_flight();
        self.refresh_waits();
        self.interrupt_current().await;
        self.stash_current_turn().await;
        self.working_tool = None;
        let runs: Vec<Id> = self
            .runs
            .iter()
            .filter(|(_, track)| track.eligible && !track.quiet)
            .map(|(run, _)| *run)
            .collect();
        let server = Arc::clone(&self.server);
        let context = server.command_context();
        for run in runs {
            match crate::commands::execute(
                &context,
                &self.account,
                &self.credential,
                Id::new(),
                CommandCall::RunStop { run },
            )
            .await
            {
                Ok(outcome) => {
                    for bot in &outcome.queued {
                        self.server.runs.enqueue_deps(&self.server.run_deps(), *bot);
                    }
                }
                Err(error) => {
                    tracing::debug!(
                        target: "neha::voice",
                        event = "voice.native.run_stop",
                        code = error.code().as_str(),
                        chat_id = %self.chat,
                        "a stop_work found no Run to stop"
                    );
                }
            }
        }
        let state = if self.waits.is_empty() {
            "listening"
        } else {
            "waiting"
        };
        self.force_state(state, None).await;
    }

    /// Milliseconds since the Unix epoch according to the Space clock.
    fn now_ms(&self) -> u64 {
        let micros = self.server.plane.clock().now().as_microseconds().max(0);
        u64::try_from(micros / 1_000).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        INITIAL_OUTPUT_TOKENS, OUTPUT_BYTES_PER_MS, estimated_output_audio_tokens,
        output_tokens_per_second, renewal_estimate, renewal_estimate_with_image,
    };
    use neha::billing::estimate_call_reservation_micro_usd;
    use neha::usage::{ModelPricing, RealtimePricing};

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

    #[test]
    fn the_tool_registry_is_rust_owned_and_inspect_is_optional() {
        use super::{CachedToolResult, ToolCache, ToolLookup, talker_tools};
        use neha_model_client::RealtimeToolDefinition;
        use std::time::Duration;

        let base = talker_tools(false);
        let names: Vec<&str> = base.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, vec!["delegate_to_bot", "pause_or_stop_work"]);
        // The delegate schema is the same closed schema the adapter's default
        // used, so existing sessions keep their exact contract.
        assert_eq!(
            base[0].parameters,
            serde_json::json!({
                "type": "object",
                "properties": {
                    "instruction": {
                        "type": "string",
                        "description": "What the Bot should do or answer, in the user's words.",
                    },
                },
                "required": ["instruction"],
                "additionalProperties": false,
            })
        );
        let pause = &base[1].parameters;
        assert_eq!(pause["additionalProperties"], false);
        assert_eq!(
            pause["properties"]["action"]["enum"],
            serde_json::json!(["pause_screen", "resume_screen", "stop_run"])
        );

        let with_inspect: Vec<String> = talker_tools(true)
            .into_iter()
            .map(|tool: RealtimeToolDefinition| tool.name)
            .collect();
        assert_eq!(
            with_inspect,
            vec!["delegate_to_bot", "pause_or_stop_work", "inspect_screen"]
        );
        let inspect = &talker_tools(true)[2].parameters;
        assert_eq!(
            inspect,
            &serde_json::json!({
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 1000,
                        "description": "What to look for on the screen.",
                    },
                },
                "required": ["question"],
                "additionalProperties": false,
            })
        );

        // The cache keeps at most eight images and reports an evicted or old
        // duplicate as expired rather than acting again.
        let mut cache = ToolCache::default();
        let image = || super::CachedScreenImage {
            media_type: "image/jpeg".to_owned(),
            bytes: vec![1; 8],
        };
        let now = std::time::Instant::now();
        for index in 0..9 {
            cache.insert(
                format!("call_{index}"),
                CachedToolResult {
                    output: "ok".to_owned(),
                    image: Some(image()),
                    stored_at: now,
                },
                now,
            );
        }
        assert!(matches!(cache.lookup("call_0", now), ToolLookup::Missing));
        assert!(matches!(cache.lookup("call_8", now), ToolLookup::Found(_)));
        cache.insert(
            "old".to_owned(),
            CachedToolResult {
                output: "old".to_owned(),
                image: None,
                stored_at: now,
            },
            now,
        );
        assert!(matches!(
            cache.lookup("old", now + Duration::from_secs(301)),
            ToolLookup::Expired
        ));
    }

    #[test]
    fn the_renewal_estimate_grows_with_cumulative_output_audio() {
        // OpenAI realtime audio is estimated at 20 tokens/s and Qwen-Omni at
        // 25 tokens/s; both round up so a hold stays conservative.
        let initial = renewal_estimate(60_000, 0, 20);
        assert_eq!(initial.audio_milliseconds, 60_000);
        assert_eq!(initial.max_output_tokens, INITIAL_OUTPUT_TOKENS);
        let initial_qwen = renewal_estimate(60_000, 0, 25);
        assert_eq!(initial_qwen.max_output_tokens, INITIAL_OUTPUT_TOKENS);

        // 2,400 ms of sent output audio is 48 OpenAI audio tokens (and 60
        // Qwen-Omni tokens) on top of the base.
        let after = renewal_estimate(120_000, 2_400 * OUTPUT_BYTES_PER_MS, 20);
        assert_eq!(after.max_output_tokens, INITIAL_OUTPUT_TOKENS + 48);
        let after_qwen = renewal_estimate(120_000, 2_400 * OUTPUT_BYTES_PER_MS, 25);
        assert_eq!(after_qwen.max_output_tokens, INITIAL_OUTPUT_TOKENS + 60);
        let after_estimate = renewal_estimate(120_000, 100_000, 20);
        assert_eq!(
            after_estimate.max_output_tokens,
            INITIAL_OUTPUT_TOKENS + 42,
            "100,000 bytes at 20 tok/s rounds up to 42 tokens"
        );
        assert!(after_estimate.max_output_tokens > initial.max_output_tokens);

        // The realtime estimator charges both the larger input and the extra
        // output tokens: the held amount grows with the conversation.
        let pricing = realtime_pricing();
        let first = estimate_call_reservation_micro_usd(Some(&pricing), initial);
        assert_eq!(first, 281_344, "60 s input and 4096 output tokens");
        let second = estimate_call_reservation_micro_usd(Some(&pricing), after_estimate);
        assert_eq!(second, 303_232, "120 s input and 4096 + 42 output tokens");
        let second_qwen = estimate_call_reservation_micro_usd(
            Some(&pricing),
            renewal_estimate(120_000, 100_000, 25),
        );
        assert_eq!(
            second_qwen, 303_936,
            "Qwen 25 tok/s estimates 53 output tokens for the same bytes"
        );
        assert!(second > first);
    }

    #[test]
    fn the_renewal_estimate_saturates_a_long_output_history() {
        let huge = renewal_estimate(0, u64::MAX, 20);
        assert_eq!(huge.max_output_tokens, u32::MAX);
        assert_eq!(huge.audio_milliseconds, 0);
        // No overflow when the input millisecond counter is also large.
        let long = renewal_estimate(u64::MAX, u64::MAX, 25);
        assert_eq!(long.audio_milliseconds, u64::MAX);
        assert_eq!(long.max_output_tokens, u32::MAX);
    }

    #[test]
    fn output_rates_and_the_image_precheck_estimate_follow_the_dialect() {
        use neha::model::RealtimeDialogKind::{DashScopeQwenOmni, OpenAiRealtime};

        assert_eq!(output_tokens_per_second(Some(OpenAiRealtime)), 20);
        assert_eq!(output_tokens_per_second(Some(DashScopeQwenOmni)), 25);
        assert_eq!(output_tokens_per_second(None), 20);
        assert_eq!(
            estimated_output_audio_tokens(2_400 * OUTPUT_BYTES_PER_MS, 20),
            48
        );
        assert_eq!(
            estimated_output_audio_tokens(2_400 * OUTPUT_BYTES_PER_MS, 25),
            60
        );
        assert_eq!(
            estimated_output_audio_tokens(u64::MAX, 25),
            u64::MAX.div_ceil(48_000)
        );

        // A 4,096-token screenshot costs more at the image rate than at the
        // text rate; the precheck estimate adds enough text-equivalent tokens
        // to reserve at least that image cost.
        let mut with_image = realtime_pricing();
        if let Some(realtime) = with_image.realtime.as_deref_mut() {
            realtime.image_input_per_million = Some(5_000_000);
        }
        let plain = renewal_estimate(0, 0, 20);
        let with_image_estimate = renewal_estimate_with_image(Some(&with_image), 0, 0, 20, 4_096);
        assert_eq!(with_image_estimate.estimated_input_tokens, 5_120);
        let plain_cost = estimate_call_reservation_micro_usd(Some(&with_image), plain);
        let image_cost =
            estimate_call_reservation_micro_usd(Some(&with_image), with_image_estimate);
        assert_eq!(image_cost - plain_cost, 20_480, "4096 image tokens at $5/M");
        // Qwen-Omni has no image rate, so its estimate stays unchanged.
        let qwen = renewal_estimate_with_image(Some(&realtime_pricing()), 0, 0, 25, 4_096);
        assert_eq!(qwen.estimated_input_tokens, 0);
    }

    #[test]
    fn qwen_gets_no_openai_voice_and_no_screen_inspection() {
        use super::{adapter_voice, inspect_tool_enabled};
        use neha::model::RealtimeDialogKind::{DashScopeQwenOmni, OpenAiRealtime};

        let mut with_image = realtime_pricing();
        if let Some(realtime) = with_image.realtime.as_deref_mut() {
            realtime.image_input_per_million = Some(5_000_000);
        }
        assert!(inspect_tool_enabled(
            OpenAiRealtime,
            Some(&with_image),
            true
        ));
        assert!(!inspect_tool_enabled(
            OpenAiRealtime,
            Some(&realtime_pricing()),
            true
        ));
        assert!(!inspect_tool_enabled(
            OpenAiRealtime,
            Some(&with_image),
            false
        ));
        assert!(
            !inspect_tool_enabled(DashScopeQwenOmni, Some(&with_image), true),
            "a Qwen-Omni session never advertises screen inspection"
        );

        // OpenAI keeps its built-in voice preference; Qwen always lets its
        // adapter use the default voice `Tina`.
        assert_eq!(adapter_voice(OpenAiRealtime, Some("alloy")), Some("alloy"));
        assert_eq!(adapter_voice(OpenAiRealtime, Some("nova")), Some("nova"));
        assert_eq!(adapter_voice(DashScopeQwenOmni, Some("alloy")), None);
        assert_eq!(adapter_voice(DashScopeQwenOmni, Some("Tina")), None);
    }
}
