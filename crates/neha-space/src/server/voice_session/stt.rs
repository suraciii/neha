//! Speech-to-text: the transcription Model a conversation listens with,
//! the utterance lifecycle from `start` to its committed text, barge-in,
//! and the Message the transcript becomes.

use super::state::SttStream;
use super::*;

/// How often an open continuous transcription stream re-checks quota and
/// renews its hold. The Provider bills the streamed audio by the minute.
const STT_STREAM_RENEW_INTERVAL: Duration = Duration::from_secs(60);

/// How long a continuous speech stop waits for a Final or ItemFailed before
/// releasing the utterance.
const STT_SPEECH_STOP_TAIL: Duration = Duration::from_millis(1_500);

/// Audio queued a stream quota hold covers until its next renewal.
const STT_STREAM_LOOKAHEAD_MS: u64 = 60_000;

/// The speech-to-text Model a conversation transcribes with.
pub(super) struct SttPlan {
    pub(super) target: Target,
    /// Whether a realtime transcription session may feed it.
    pub(super) streaming: bool,
    /// A separate HTTP-capable transcription Model for the fallback; `None`
    /// when the Space has only a live-only Model, so a failed realtime session
    /// must not post WAV audio to an endpoint that cannot serve it.
    pub(super) fallback: Option<Target>,
    /// The language hint the session query asked the Provider to expect.
    pub(super) language: Option<String>,
    /// The resolved upstream voice-activity detection for a continuous
    /// session; `None` keeps the manual start/stop/commit protocol.
    pub(super) turn_detection: Option<SttTurnDetection>,
}

impl Conversation {
    /// Handles one client text frame.
    pub(super) async fn on_client_text(&mut self, text: &str) {
        let value: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(_) => {
                self.error("bad_request", "the voice frame is not valid JSON")
                    .await;
                return;
            }
        };
        let frame: VoiceClientFrame = match serde_json::from_value(value) {
            Ok(frame) => frame,
            Err(_) => {
                self.error("bad_request", "the voice frame is not understood")
                    .await;
                return;
            }
        };
        match frame {
            VoiceClientFrame::Start { mode } => self.on_start(mode).await,
            VoiceClientFrame::Stop => self.on_stop().await,
            VoiceClientFrame::Cancel => {
                if self.stt_continuous {
                    // Continuous streaming has no client utterance to cancel;
                    // the persistent session stays open across utterances.
                    return;
                }
                // Abandon the uncommitted utterance: its audio, live session,
                // and in-flight transcription go without a final transcript
                // or a Message.
                self.cancel_utterance();
                self.settle_listening().await;
            }
            VoiceClientFrame::BargeIn => {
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
                // A wait the screen answers stays a wait; otherwise the
                // listener is back to listening. The active Run keeps working
                // so the next words steer it.
                let state = if self.waiting.is_empty() {
                    "listening"
                } else {
                    "waiting"
                };
                self.force_state(state, None).await;
            }
            VoiceClientFrame::StopWork => {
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
                self.stop_playback();
                self.working_tool = None;
                self.working_announced = false;
                self.queue_active_stops();
                self.stop_pending().await;
                let state = if self.waiting.is_empty() {
                    "listening"
                } else {
                    "waiting"
                };
                self.force_state(state, None).await;
            }
            VoiceClientFrame::Mode { mode } => self.on_mode(mode).await,
            VoiceClientFrame::ClientInfo {
                aec_active,
                audio_formats,
            } => {
                self.echo_guard.set_aec_active(aec_active);
                self.allow_mp3 = audio_formats
                    .as_deref()
                    .is_some_and(|formats| formats.iter().any(|format| format == "mp3"));
            }
            VoiceClientFrame::ReleaseScreenControl => {
                if super::release_screen_control(&self.server, &self.account, self.bot).await {
                    self.send(text_frame(VoiceServerFrame::ScreenControl {
                        controlled: false,
                        open_screen: false,
                    }))
                    .await;
                }
            }
            VoiceClientFrame::Playback { .. } | VoiceClientFrame::BargeInAt { .. } => {
                // A Cascade conversation never selected the native engine, so a
                // playback clock or precise barge carries no meaning here.
            }
            VoiceClientFrame::Ping => {
                self.send(text_frame(VoiceServerFrame::Pong)).await;
            }
        }
    }

    /// Appends one audio frame to the utterance.
    ///
    /// In hands-free mode, raw audio arriving without a `start` lazily enters
    /// continuous streaming: one persistent upstream-VAD session drives
    /// utterances until the Model falls back, the mode becomes push-to-talk,
    /// or the socket closes. A manual `start` that arrived first keeps the
    /// existing utterance path.
    pub(super) async fn on_client_audio(&mut self, bytes: &[u8]) {
        if self.utterance.recording {
            if bytes.len() > MAX_AUDIO_FRAME_BYTES {
                self.reject_audio("an audio frame is larger than 64 KiB")
                    .await;
            } else if self.utterance.pcm.len() + bytes.len() > MAX_UTTERANCE_BYTES {
                self.reject_audio("the utterance is longer than 15 minutes")
                    .await;
            } else {
                self.utterance.pcm.extend_from_slice(bytes);
                if self.stt_continuous {
                    // The rolling window keeps the audio around any next
                    // speech start that overlaps this utterance.
                    self.push_stt_prebuffer(bytes);
                }
                self.send_stt_audio(bytes);
            }
            return;
        }
        if !self.stt_continuous && self.can_enter_continuous() {
            if !self.reserve_transcription(MAX_UTTERANCE_MS).await {
                self.leave_continuous_for_failure().await;
                self.settle_listening().await;
                return;
            }
            self.utterance.reservation = None;
            self.stt_continuous = true;
            let turn_detection = self.stt.as_ref().and_then(|plan| plan.turn_detection);
            if !self.start_streaming_stt(turn_detection) {
                self.stt_continuous = false;
                return;
            }
        }
        if !self.stt_continuous {
            return;
        }
        if bytes.len() > MAX_AUDIO_FRAME_BYTES {
            self.reject_audio("an audio frame is larger than 64 KiB")
                .await;
            return;
        }
        self.push_stt_prebuffer(bytes);
        if self.stt_session.is_some() {
            self.send_stt_audio(bytes);
        } else if self.stt_open_task.is_none() && self.can_enter_continuous() {
            if !self.reserve_transcription(MAX_UTTERANCE_MS).await {
                self.leave_continuous_for_failure().await;
                self.settle_listening().await;
                return;
            }
            self.utterance.reservation = None;
            let turn_detection = self.stt.as_ref().and_then(|plan| plan.turn_detection);
            if !self.start_streaming_stt(turn_detection) {
                self.stt_continuous = false;
                self.stt_prebuffer.clear();
            }
        }
    }

    /// Sends audio to the open transcription session, counting what a
    /// continuous stream sent for its ledger settlement.
    fn send_stt_audio(&mut self, bytes: &[u8]) {
        if let Some(session) = &self.stt_session
            && session.send_pcm16(bytes)
            && self.stt_continuous
        {
            self.utterance.stream.audio_bytes = self
                .utterance
                .stream
                .audio_bytes
                .saturating_add(bytes.len() as u64);
        }
    }

    /// Appends audio to the rolling window kept for a speech start that has
    /// not claimed it yet, retaining at most [`STT_PREBUFFER_BYTES`].
    fn push_stt_prebuffer(&mut self, bytes: &[u8]) {
        self.stt_prebuffer.extend_from_slice(bytes);
        if self.stt_prebuffer.len() > STT_PREBUFFER_BYTES {
            let excess = self.stt_prebuffer.len() - STT_PREBUFFER_BYTES;
            self.stt_prebuffer.drain(..excess);
        }
    }

    /// Whether raw hands-free audio may open a persistent upstream-VAD
    /// session for this conversation.
    fn can_enter_continuous(&self) -> bool {
        self.mode == "hands_free"
            && !self.utterance.recording
            && !self.stt_fallback
            && !self.transcription_pending()
            && self.stt_session.is_none()
            && self
                .stt
                .as_ref()
                .is_some_and(|plan| plan.streaming && plan.turn_detection.is_some())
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
        self.on_mode(mode).await;
        if self.stt_continuous {
            // The Space drives the utterances in continuous hands-free mode;
            // a stray start neither opens a second dialogue nor replaces the
            // persistent session.
            return;
        }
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
        // Manual utterances keep the start/stop/commit protocol even when
        // the Model supports upstream VAD: only continuous sessions let the
        // Provider end turns itself.
        self.start_streaming_stt(None);
        self.settle_listening().await;
    }

    /// Whether a closed utterance is still waiting for its transcript.
    fn transcription_pending(&self) -> bool {
        !self.utterance.recording
            && (self.stt_task.is_some() || self.finalizing || self.stt_open_task.is_some())
    }

    /// Remembers the mode the client asked for.
    async fn on_mode(&mut self, mode: Option<String>) {
        match mode.as_deref() {
            Some("hands_free") => self.mode = "hands_free",
            Some("push_to_talk") => {
                self.mode = "push_to_talk";
                if self.stt_continuous {
                    // Push-to-talk returns to the explicit start/stop path.
                    // The plan keeps its VAD setting so hands-free audio can
                    // lazily enter continuous streaming again later.
                    self.close_continuous_session().await;
                }
            }
            _ => {}
        }
    }

    /// Ends one utterance: a realtime session is committed, a recording goes
    /// to the transcription endpoint, and silence is dropped.
    async fn on_stop(&mut self) {
        if self.stt_continuous {
            // Upstream VAD owns speech boundaries; stop is a manual-protocol
            // frame and must not end the persistent stream.
            return;
        }
        if !self.utterance.recording {
            return;
        }
        self.utterance.recording = false;
        let session_open = self
            .stt_session
            .as_ref()
            .is_some_and(|session| !session.is_closed());
        if session_open {
            // Nothing worth a Provider's while: no Message, no ledger row.
            if self.utterance.pcm.len() < MIN_UTTERANCE_BYTES
                && !self.utterance.has_final_segments()
                && self.utterance.final_text.is_none()
            {
                self.cancel_utterance();
                self.acknowledge_empty_transcript().await;
                self.settle_listening().await;
                return;
            }
            // Commit for the closing segment even when an earlier segment
            // already arrived: the words spoken after it are still pending.
            if let Some(session) = &self.stt_session {
                session.commit();
            }
            self.finalizing = true;
        } else if self.utterance.pcm.len() < MIN_UTTERANCE_BYTES && !self.utterance_has_final_text()
        {
            // Nothing worth a Provider's while: no Message, no ledger row.
            self.cancel_utterance();
            self.acknowledge_empty_transcript().await;
            self.settle_listening().await;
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
        } else if self.utterance_has_final_text() && !self.stt_fallback {
            // The live session ended before the release and no recording
            // endpoint can serve this Model; deliver the words that were
            // already finalized instead of dropping them.
            self.finish_streaming(false).await;
        } else {
            self.start_recording_transcription().await;
        }
    }

    /// Stops the speech the Bot is playing; the active Runs keep working so
    /// the listener's next words steer them, and a wait the screen owns stays
    /// a wait.
    fn on_barge_in(&mut self) {
        self.stop_playback();
        // The tool may still be running: let its timer re-announce the
        // working state after the interruption, without repeating this turn's
        // transition speech.
        if self.working_tool.is_some() {
            self.working_announced = false;
        }
    }

    /// Stops the Bot's playback and unsent sentences, leaving the followed
    /// Runs, the waiting state, and the working tool alone.
    fn stop_playback(&mut self) {
        self.bump_epoch();
        for (_, task) in self.tts_tasks.drain() {
            task.abort();
        }
        self.aborted_tts.clear();
        self.clear_truncated_speech();
        self.spoken.reset();
        self.speech = Speech::new();
        self.synthesizing = 0;
        self.cancel_utterance();
        self.run_outcome = None;
        self.retired_replies.clear();
        for track in self.runs.values_mut() {
            track.deferred_text.clear();
        }
    }

    /// Queues an explicit `stop_work` of every active eligible non-quiet Run,
    /// in the order they were followed.
    fn queue_active_stops(&mut self) {
        let runs: Vec<Id> = self
            .runs
            .iter()
            .filter(|(_, track)| track.eligible && !track.quiet)
            .map(|(run, _)| *run)
            .collect();
        self.pending_stops.extend(runs);
    }

    /// Stops the Runs an explicit `stop_work` named, in the order they came.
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
                    "a stop_work found no Run to stop"
                );
            }
        }
    }

    /// Forgets the current utterance's audio, final text, and reservation
    /// without touching the transcription session feeding it.
    fn reset_utterance_state(&mut self) {
        self.finalizing = false;
        self.fallback_unreserved = false;
        self.utterance.reset();
    }

    fn cancel_utterance(&mut self) {
        self.stt_pending_speech = false;
        self.reset_utterance_state();
        // Continuous streaming owns one persistent session across utterances;
        // cancelling or barging in must not close it or invalidate its events.
        if !self.stt_continuous {
            self.cancel_stt_tasks();
            // Dropping the session closes it; its forwarder then ends.
            self.stt_session = None;
        }
    }

    /// Closes the persistent continuous session and releases its current
    /// utterance. The plan's resolved turn detection stays, so hands-free
    /// audio may open a fresh continuous session later.
    async fn close_continuous_session(&mut self) {
        self.settle_continuous_stream().await;
        self.stt_continuous = false;
        self.stt_prebuffer.clear();
        self.stt_pending_speech = false;
        self.reset_utterance_state();
        self.cancel_stt_tasks();
        if let Some(session) = self.stt_session.take() {
            session.finish();
        }
    }

    /// Starts the ledger and quota hold of one persistent continuous stream.
    ///
    /// The hold covers a lookahead of streamed audio and is renewed
    /// periodically; stream audio between utterances is billed by the
    /// Provider, so it cannot go unmetered.
    async fn begin_continuous_stream_accounting(&mut self) -> Result<(), String> {
        let Some(meter) = self.transcription_meter() else {
            self.utterance.stream = SttStream::default();
            return Ok(());
        };
        let estimate = CallEstimate {
            audio_milliseconds: STT_STREAM_LOOKAHEAD_MS,
            ..CallEstimate::default()
        };
        let reservation = meter.begin_attempt(estimate).await?;
        self.utterance.stream = SttStream {
            audio_bytes: 0,
            billed_ms: 0,
            reservation,
            renew_at: Some(self.server.plane.clock().monotonic_now() + STT_STREAM_RENEW_INTERVAL),
        };
        Ok(())
    }

    /// Writes the sent audio no ledger row covers to the ledger and releases
    /// the stream's quota hold.
    async fn settle_continuous_stream(&mut self) {
        let unbilled = self.utterance.stream.unbilled_ms();
        let reservation = self.utterance.stream.reservation.take();
        let meter = self.transcription_meter();
        self.utterance.stream.audio_bytes = 0;
        self.utterance.stream.billed_ms = 0;
        self.utterance.stream.renew_at = None;
        if unbilled > 0
            && let Some(meter) = meter
        {
            tracing::info!(
                target: "neha::voice",
                event = "voice.session.transcribe",
                streaming = true,
                duration_ms = unbilled,
                chat_id = %self.chat,
                "the continuous transcription stream closed with unbilled audio"
            );
            meter
                .record_transcription_attempt(0, Usage::default(), unbilled, None)
                .await;
        }
        drop(reservation);
    }

    /// Renews the open continuous stream's quota hold, or leaves continuous
    /// streaming when the quota no longer admits it.
    async fn renew_continuous_stream(&mut self) {
        let estimate = CallEstimate {
            audio_milliseconds: self
                .utterance
                .stream
                .renewal_estimate_ms(STT_STREAM_LOOKAHEAD_MS),
            ..CallEstimate::default()
        };
        let Some(meter) = self.transcription_meter() else {
            self.utterance.stream.renew_at =
                Some(self.server.plane.clock().monotonic_now() + STT_STREAM_RENEW_INTERVAL);
            return;
        };
        let mut reservation = self.utterance.stream.reservation.take();
        let outcome = match reservation.as_mut() {
            Some(guard) => meter.renew_attempt(guard, estimate).await,
            None => meter
                .begin_attempt(estimate)
                .await
                .map(|fresh| reservation = fresh),
        };
        self.utterance.stream.reservation = reservation;
        match outcome {
            Ok(()) => {
                self.utterance.stream.renew_at =
                    Some(self.server.plane.clock().monotonic_now() + STT_STREAM_RENEW_INTERVAL);
            }
            Err(detail) => {
                tracing::warn!(
                    target: "neha::voice",
                    event = "voice.session.stt_renew_failed",
                    error_kind = "quota",
                    chat_id = %self.chat,
                    "a continuous transcription stream could not renew its quota"
                );
                self.utterance_error("quota", &detail).await;
                self.leave_continuous_for_failure().await;
                self.cancel_utterance();
                self.settle_listening().await;
            }
        }
    }

    /// The next instant at which the continuous stream needs housekeeping:
    /// a speech-stop tail deadline or a periodic quota renewal.
    pub(super) fn stt_timer_deadline(&self) -> Option<Instant> {
        let tail = self.utterance.tail_deadline;
        let renew = self
            .stt_continuous
            .then_some(self.utterance.stream.renew_at)
            .flatten();
        match (tail, renew) {
            (Some(tail), Some(renew)) => Some(tail.min(renew)),
            (tail, renew) => tail.or(renew),
        }
    }

    /// Runs due continuous-stream housekeeping from the socket loop.
    pub(super) async fn on_stt_timer(&mut self) {
        if self.expire_continuous_tail() {
            self.start_pending_continuous_speech().await;
        }
        if self.stt_continuous
            && self
                .utterance
                .stream
                .renew_at
                .is_some_and(|at| self.server.plane.clock().monotonic_now() >= at)
        {
            self.renew_continuous_stream().await;
        }
    }

    /// Settles a continuous stream when the voice socket closes.
    pub(super) async fn on_stt_closed(&mut self) {
        self.utterance.tail_deadline = None;
        self.utterance.continuation_open = false;
        if self.utterance.stream.renew_at.is_some()
            || self.utterance.stream.reservation.is_some()
            || self.utterance.stream.audio_bytes > 0
        {
            self.settle_continuous_stream().await;
        }
        self.stt_session = None;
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
        plan.turn_detection = None;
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
    ///
    /// `turn_detection` is `None` for a manual utterance (start/stop/commit)
    /// and carries the plan's resolved VAD only for a continuous session.
    fn start_streaming_stt(&mut self, turn_detection: Option<SttTurnDetection>) -> bool {
        let Some(plan) = self.stt.as_ref() else {
            return false;
        };
        if !plan.streaming || self.stt_fallback {
            return false;
        }
        let Some(kind) = streaming_transcribe_kind(&plan.target.model_name) else {
            return false;
        };
        let target = plan.target.clone();
        let language = plan.language.clone();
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
                language: language.as_deref(),
                turn_detection,
            };
            let result = server.model.connect_realtime_stt(request).await;
            let _ = events.send(LoopEvent::SttOpened { generation, result });
        });
        self.stt_open_task = Some(task.abort_handle());
        true
    }

    /// Accepts a realtime transcription handshake, or falls back to the
    /// recording endpoint for this utterance.
    pub(super) async fn on_stt_opened(
        &mut self,
        generation: u64,
        result: Result<RealtimeSttSession, ModelError>,
    ) {
        if generation != self.stt_generation {
            return;
        }
        self.stt_open_task = None;
        if self.stt_continuous {
            match result {
                Ok(session) => {
                    // The entry preflight hold is replaced by the stream's
                    // own lookahead hold, which the periodic renewal keeps.
                    self.utterance.reservation = None;
                    if let Err(detail) = self.begin_continuous_stream_accounting().await {
                        tracing::warn!(
                            target: "neha::voice",
                            event = "voice.session.transcribe",
                            ok = false,
                            error_kind = "quota",
                            chat_id = %self.chat,
                            "a continuous transcription stream was refused by quota"
                        );
                        self.utterance_error("quota", &detail).await;
                        self.leave_continuous_for_failure().await;
                        self.settle_listening().await;
                        return;
                    }
                    // Audio kept while the handshake was in flight is the
                    // session's opening audio; the rolling window stays so a
                    // speech start can claim the audio before it too.
                    if !self.stt_prebuffer.is_empty() && session.send_pcm16(&self.stt_prebuffer) {
                        self.utterance.stream.audio_bytes = self
                            .utterance
                            .stream
                            .audio_bytes
                            .saturating_add(self.stt_prebuffer.len() as u64);
                    }
                    self.accept_streaming_session(session, generation);
                }
                Err(error) => {
                    tracing::info!(
                        target: "neha::voice",
                        event = "voice.session.stt_fallback",
                        error_kind = error.transport_kind().unwrap_or("upstream"),
                        chat_id = %self.chat,
                        "a continuous realtime transcription session did not open; the recording endpoint serves"
                    );
                    self.leave_continuous_for_failure().await;
                    if self.enable_http_fallback() {
                        // No utterance was open; the fallback serves the
                        // client's future manual utterances.
                        self.fallback_unreserved = false;
                    } else {
                        self.error(
                            "stt_failed",
                            "the speech-to-text Provider did not answer; try again",
                        )
                        .await;
                    }
                }
            }
            return;
        }
        if !self.utterance.recording {
            return;
        }
        match result {
            Ok(session) => {
                // Audio captured before the socket answered was buffered in
                // the utterance; feed it now so the live transcript keeps it.
                if !self.utterance.pcm.is_empty() {
                    session.send_pcm16(&self.utterance.pcm);
                }
                self.accept_streaming_session(session, generation);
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

    /// Spawns the forwarder that turns a session's events into loop events
    /// and keeps the session itself so audio can be fed to it.
    fn accept_streaming_session(&mut self, mut session: RealtimeSttSession, generation: u64) {
        // The session's events reach the loop through a forwarder, so the
        // loop keeps the session itself to feed audio.
        let mut receiver = std::mem::replace(session.events(), mpsc::channel::<SttEvent>(1).1);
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

    /// Handles one event of the realtime transcription session. Events from
    /// an older generation, or after the session was already cleared, are
    /// ignored: the adapter always follows an Error with a Closed, and a new
    /// utterance's session may open before the old socket finishes closing.
    pub(super) async fn on_stt(&mut self, generation: u64, event: SttEvent) {
        if generation != self.stt_generation || self.stt_session.is_none() {
            return;
        }
        if self.stt_continuous {
            self.on_continuous_stt(event).await;
            return;
        }
        match event {
            SttEvent::Ready
            | SttEvent::SpeechStarted
            | SttEvent::SpeechStopped
            | SttEvent::ItemFailed => {}
            SttEvent::Partial(text) => {
                // A partial that already reads like the Bot's own speech is
                // not shown; the final is checked again before it is sent.
                if !self.echo_filtering_applies()
                    || !self
                        .echo_guard
                        .is_echo(&text, self.server.plane.clock().monotonic_now())
                {
                    self.send(text_frame(VoiceServerFrame::PartialTranscript { text }))
                        .await;
                }
            }
            SttEvent::Final { text, duration_ms } => {
                if self.finalizing {
                    self.utterance.final_ms = duration_ms;
                    self.utterance.final_text = Some(text);
                    self.finish_streaming(false).await;
                } else if self.utterance.recording {
                    // A streaming Provider may finish one turn before the
                    // listener releases push-to-talk. Remember the segment
                    // and preview it; Stop commits the tail and the final is
                    // their join.
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        return;
                    }
                    let preview = self.utterance.push_final_segment(trimmed);
                    if !self.echo_filtering_applies()
                        || !self
                            .echo_guard
                            .is_echo(&preview, self.server.plane.clock().monotonic_now())
                    {
                        self.send(text_frame(VoiceServerFrame::PartialTranscript {
                            text: preview,
                        }))
                        .await;
                    }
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
                } else if self.finalizing && self.utterance_has_final_text() {
                    // No recording fallback: deliver the segments the Provider
                    // already finalized instead of failing the utterance.
                    self.finish_streaming(false).await;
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
                } else if self.finalizing && self.utterance_has_final_text() {
                    self.finish_streaming(false).await;
                } else {
                    self.fail_transcription().await;
                }
            }
        }
    }

    /// Whether this utterance already holds finalized text (early segments or
    /// a closing final) that can be delivered without the live session.
    fn utterance_has_final_text(&self) -> bool {
        self.utterance.has_final_segments() || self.utterance.final_text.is_some()
    }

    /// Whether playback-echo filtering applies in the current mode and wait
    /// state: push-to-talk and a sole Question answer are never dropped.
    fn echo_filtering_applies(&self) -> bool {
        super::state::echo_filtering_applies(self.mode, self.waiting.only_question())
    }

    /// Handles one event of the persistent continuous session.
    async fn on_continuous_stt(&mut self, event: SttEvent) {
        match event {
            SttEvent::Ready => {}
            SttEvent::SpeechStarted => self.on_continuous_speech_started().await,
            SttEvent::SpeechStopped => self.on_continuous_speech_stopped(),
            SttEvent::Partial(text) => {
                // Transcript previews belong to the utterance the Provider
                // heard; audio the Space ignored (a wait, echo without AEC)
                // shows nothing.
                if self.utterance.recording
                    && (!self.echo_filtering_applies()
                        || !self
                            .echo_guard
                            .is_echo(&text, self.server.plane.clock().monotonic_now()))
                {
                    self.send(text_frame(VoiceServerFrame::PartialTranscript { text }))
                        .await;
                }
            }
            SttEvent::Final { text, duration_ms } => {
                self.on_continuous_final(text, duration_ms).await;
            }
            SttEvent::ItemFailed => self.on_continuous_item_failed().await,
            SttEvent::Error(error) => self.on_continuous_failure(Some(error)).await,
            SttEvent::Closed => self.on_continuous_failure(None).await,
        }
    }

    /// A speech stop arms the short tail window: its Final or ItemFailed
    /// should release the utterance, but a Provider that produces neither
    /// must not hold it (and its quota) indefinitely.
    fn on_continuous_speech_stopped(&mut self) {
        if self.utterance.recording {
            self.utterance.tail_deadline =
                Some(self.server.plane.clock().monotonic_now() + STT_SPEECH_STOP_TAIL);
        }
    }

    /// A continuous Final dispatches the current utterance, or a late valid
    /// Final for a short-pause continuation whose utterance the tail window
    /// already released. An ignored speech start's Final is still dropped.
    async fn on_continuous_final(&mut self, text: String, duration_ms: Option<u64>) {
        if !self.utterance.recording {
            if !self.utterance.continuation_open {
                return;
            }
            // Never bypass a screen-owned wait or non-AEC echo guard via a
            // continuation Final that arrived without a preceding SpeechStarted.
            if self.has_blocking_wait()
                || (self.state == Some("speaking") && !self.echo_guard.aec_active())
            {
                self.utterance.continuation_open = false;
                return;
            }
            self.utterance.continuation_open = false;
            self.utterance.tail_deadline = None;
            if text.trim().is_empty() {
                self.utterance.reset();
                if !matches!(self.state, Some("speaking" | "thinking" | "working")) {
                    self.acknowledge_empty_transcript().await;
                    self.settle_listening().await;
                }
                return;
            }
            if self.state == Some("speaking") {
                self.on_barge_in();
                self.settle_listening().await;
            }
            self.utterance.final_ms = duration_ms;
            self.utterance.final_text = Some(text);
            self.finish_streaming(true).await;
            if !self.has_blocking_wait() {
                self.utterance.continuation_open = true;
            }
            self.start_pending_continuous_speech().await;
            return;
        }
        self.utterance.tail_deadline = None;
        self.utterance.final_ms = duration_ms;
        self.utterance.final_text = Some(text);
        self.finish_streaming(true).await;
        // A Provider such as Deepgram Nova can emit a follow-up `speech_final`
        // after a short pause without a second `SpeechStarted`; keep the
        // continuation window open while listening (never across blocking waits).
        if !self.has_blocking_wait() {
            self.utterance.continuation_open = true;
        }
        self.start_pending_continuous_speech().await;
    }

    /// Releases a continuous utterance whose speech stopped and whose tail
    /// window expired without a Final. A late valid Final may still dispatch
    /// it as a short-pause continuation.
    fn expire_continuous_tail(&mut self) -> bool {
        let Some(deadline) = self.utterance.tail_deadline else {
            return false;
        };
        if !self.utterance.recording || self.server.plane.clock().monotonic_now() < deadline {
            return false;
        }
        self.utterance.tail_deadline = None;
        self.utterance.recording = false;
        self.utterance.reservation = None;
        self.utterance.continuation_open = true;
        tracing::debug!(
            target: "neha::voice",
            event = "voice.session.stt_tail",
            chat_id = %self.chat,
            "a continuous speech stopped without a final; released its utterance"
        );
        true
    }

    /// A Provider speech start opens one continuous utterance, or marks a
    /// speech that began while the current utterance still recorded.
    async fn on_continuous_speech_started(&mut self) {
        if self.expire_continuous_tail() {
            self.start_pending_continuous_speech().await;
        }
        let was_speaking = self.state == Some("speaking");
        // Check screen-owned waits and non-AEC echo guards BEFORE releasing a
        // tail window so an ignored echo/wait SpeechStarted never kills a
        // legitimate in-flight Final.
        if self.has_blocking_wait() || (was_speaking && !self.echo_guard.aec_active()) {
            self.stt_pending_speech = false;
            if !self.utterance.recording {
                self.utterance.continuation_open = false;
            }
            return;
        }
        if self.utterance.recording {
            // If the Bot is speaking with AEC and a prior speech already stopped
            // (waiting in its phantom tail window), barge in immediately without
            // waiting 1.5 s; `on_barge_in()` cancels the stale utterance, so
            // open the fresh utterance right away.
            if was_speaking && self.utterance.tail_deadline.is_some() {
                self.on_barge_in();
                self.settle_listening().await;
                self.open_continuous_utterance().await;
                return;
            }
            self.stt_pending_speech = true;
            return;
        }
        if was_speaking {
            // Server-driven barge-in: stop the playback, keep the Run and
            // its tool alive, and return to listening. The transcript that
            // follows steers the active Run.
            self.on_barge_in();
            self.settle_listening().await;
        }
        self.open_continuous_utterance().await;
    }

    /// Reserves and opens the current continuous utterance from the rolling
    /// prebuffer, which holds the audio before the Provider's speech start.
    async fn open_continuous_utterance(&mut self) {
        self.stt_pending_speech = false;
        self.reset_utterance_state();
        // The persistent stream's own hold covers this utterance; periodic
        // renewal keeps the quota checked while the stream stays open.
        self.utterance.recording = true;
        self.utterance.pcm = std::mem::take(&mut self.stt_prebuffer);
        self.utterance.pcm.truncate(MAX_UTTERANCE_BYTES);
        self.utterance.final_text = None;
        self.utterance.final_ms = None;
    }

    /// Opens a speech that started while the previous utterance recorded,
    /// once that utterance ended or failed.
    async fn start_pending_continuous_speech(&mut self) {
        if !self.stt_pending_speech {
            return;
        }
        if !self.stt_continuous || self.stt_session.is_none() || self.utterance.recording {
            self.stt_pending_speech = false;
            return;
        }
        if self.has_blocking_wait() {
            self.stt_pending_speech = false;
            return;
        }
        let was_speaking = self.state == Some("speaking");
        if was_speaking && !self.echo_guard.aec_active() {
            self.stt_pending_speech = false;
            return;
        }
        if was_speaking {
            self.on_barge_in();
            self.settle_listening().await;
        }
        self.open_continuous_utterance().await;
    }

    /// One item's transcription failed: release its reservation without
    /// billing or a recording fallback, keep the session open, and open any
    /// pending next speech.
    async fn on_continuous_item_failed(&mut self) {
        if self.utterance.recording {
            self.reset_utterance_state();
            self.acknowledge_empty_transcript().await;
            self.settle_listening().await;
        } else if self.utterance.continuation_open {
            self.utterance.reset();
            if matches!(self.state, Some("speaking" | "thinking" | "working")) {
                return;
            }
            self.acknowledge_empty_transcript().await;
            self.settle_listening().await;
        }
        self.start_pending_continuous_speech().await;
    }

    /// Whether a screen wait voice cannot answer is active: any Approval,
    /// credential request, or takeover blocks, while a single Question may
    /// still be answered by the next transcript.
    fn has_blocking_wait(&self) -> bool {
        self.waiting
            .entries
            .values()
            .any(|entry| !matches!(entry.waiting, Waiting::Question { .. }))
    }

    /// Leaves continuous streaming on a session failure: tells the client to
    /// return to its local VAD before any error, and keeps the current
    /// utterance's audio and reservation for the caller to salvage or release.
    async fn leave_continuous_for_failure(&mut self) {
        self.settle_continuous_stream().await;
        self.stt_continuous = false;
        self.stt_prebuffer.clear();
        self.stt_pending_speech = false;
        self.utterance.tail_deadline = None;
        self.utterance.continuation_open = false;
        if let Some(plan) = self.stt.as_mut() {
            plan.turn_detection = None;
        }
        self.finalizing = false;
        self.cancel_stt_tasks();
        // Dropping the persistent session closes it; its forwarder ends.
        self.stt_session = None;
        self.send(text_frame(VoiceServerFrame::TurnDetection {
            server_vad: false,
        }))
        .await;
    }

    /// A continuous session failed or closed. The client is told to fall
    /// back to local VAD, then a meaningful current utterance is salvaged
    /// through the HTTP fallback (or reported); a session failure between
    /// utterances only switches future manual utterances to the fallback.
    async fn on_continuous_failure(&mut self, error: Option<ModelError>) {
        let active = self.utterance.recording;
        let salvageable = active && self.utterance.pcm.len() >= MIN_UTTERANCE_BYTES;
        match &error {
            Some(error) => tracing::warn!(
                target: "neha::voice",
                event = "voice.session.stt_fallback",
                error_kind = error.transport_kind().unwrap_or("upstream"),
                chat_id = %self.chat,
                "a continuous realtime transcription session failed; the recording endpoint serves"
            ),
            None => tracing::info!(
                target: "neha::voice",
                event = "voice.session.stt_fallback",
                chat_id = %self.chat,
                "a continuous realtime transcription session closed; the recording endpoint serves"
            ),
        }
        self.leave_continuous_for_failure().await;
        self.utterance.recording = false;
        if salvageable {
            if self.enable_http_fallback() {
                self.start_recording_transcription().await;
            } else {
                self.fail_transcription().await;
            }
            return;
        }
        self.utterance.reset();
        if active {
            self.acknowledge_empty_transcript().await;
            self.settle_listening().await;
        }
        if self.enable_http_fallback() {
            // No WAV upload now: the fallback serves future manual
            // utterances, whose `start` reserves its own meter.
            self.fallback_unreserved = false;
        } else {
            self.error(
                "stt_failed",
                "the speech-to-text Provider did not answer; try again",
            )
            .await;
        }
    }

    /// Ends a realtime transcription that gave its final text, bills its
    /// audio, and hands the words to the Bot.
    async fn finish_streaming(&mut self, keep_session: bool) {
        self.finalizing = false;
        if !keep_session && let Some(session) = self.stt_session.take() {
            session.finish();
        }
        let last = self.utterance.final_text.take();
        let had_segments = self.utterance.has_final_segments();
        if last.is_none() && !had_segments {
            return;
        }
        let text = self.utterance.text_with(last.as_deref());
        let measured_ms = self.utterance.milliseconds();
        let reported_ms = self.utterance.final_ms.take();
        let milliseconds = if keep_session {
            // One stream serves every utterance and the Provider bills the
            // audio it actually sent. Overlapping prebuffers and audio between
            // utterances make per-utterance measured lengths count the same
            // stream audio twice, so bill the stream's high-water mark: only
            // what was sent since the previous utterance's row.
            self.utterance.stream.unbilled_ms()
        } else if had_segments {
            // Early segments were billed by no earlier row; the utterance's
            // own measured audio covers them and the closing segment.
            measured_ms
        } else {
            reported_ms.unwrap_or(measured_ms)
        };
        if let Some(meter) = self.transcription_meter() {
            meter
                .record_transcription_attempt(0, Usage::default(), milliseconds, None)
                .await;
        }
        if keep_session {
            self.utterance.stream.billed_ms = self.utterance.stream.sent_ms();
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
    /// socket loop, so a close, barge-in, or stop_work can abort it and let
    /// the conversation slot go immediately.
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
        let language = plan.language.clone();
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
                timestamps: false,
                language: language.as_deref(),
                prompt: None,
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
    pub(super) async fn on_transcribed(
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
    pub(super) async fn on_finalize_deadline(&mut self) {
        if !self.finalizing {
            return;
        }
        self.stt_session = None;
        self.finalizing = false;
        if self.enable_http_fallback() {
            self.start_recording_transcription().await;
        } else if self.utterance_has_final_text() {
            // The live session already finalized earlier segments; return
            // them rather than losing them when the tail final is late.
            self.finish_streaming(false).await;
        } else {
            self.fail_transcription().await;
        }
    }

    /// Sends the final transcript and hands the words to the Bot: a voice
    /// answer to a waiting Question, or an ordinary Message.
    async fn complete_utterance(&mut self, text: &str) {
        if self.echo_filtering_applies()
            && self
                .echo_guard
                .is_echo(text, self.server.plane.clock().monotonic_now())
        {
            // The Bot's own speech came back through the microphone: drop it
            // before it can become a Message or start a Run. The heard text
            // itself is never logged.
            tracing::info!(
                target: "neha::voice",
                event = "voice.session.echo",
                chat_id = %self.chat,
                chars = text.chars().count(),
                "a transcript that sounded like the Bot's own speech was dropped"
            );
            self.utterance.reset();
            self.acknowledge_empty_transcript().await;
            self.settle_listening().await;
            return;
        }
        self.send(text_frame(VoiceServerFrame::FinalTranscript {
            text: text.to_owned(),
        }))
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
                    multi,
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
        let decision = voice_decision(text, &options, multi);
        self.reset_working_turn();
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
                            multi,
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
        self.reset_working_turn();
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

    /// A new committed user utterance begins a new turn for the long-tool
    /// transition: a tool still running may announce its working state once
    /// more.
    fn reset_working_turn(&mut self) {
        self.working_spoken = false;
        if self.working_tool.is_some() {
            self.working_announced = false;
        }
    }
}
