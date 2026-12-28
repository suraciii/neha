//! Speech-to-text: the transcription Model a conversation listens with,
//! the utterance lifecycle from `start` to its committed text, barge-in,
//! and the Message the transcript becomes.

use super::*;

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
            VoiceClientFrame::Mode { mode } => self.on_mode(mode),
            VoiceClientFrame::ClientInfo { aec_active } => {
                self.echo_guard.set_aec_active(aec_active);
            }
            VoiceClientFrame::Ping => {
                self.send(text_frame(VoiceServerFrame::Pong)).await;
            }
        }
    }

    /// Appends one audio frame to the utterance.
    pub(super) async fn on_client_audio(&mut self, bytes: &[u8]) {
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

    /// Queues an explicit `stop_work` of every active non-quiet Run, in the
    /// order they were followed.
    fn queue_active_stops(&mut self) {
        let runs: Vec<Id> = self
            .runs
            .iter()
            .filter(|(_, track)| !track.quiet)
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
            };
            let result = server.model.connect_realtime_stt(request).await;
            let _ = events.send(LoopEvent::SttOpened { generation, result });
        });
        self.stt_open_task = Some(task.abort_handle());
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
    pub(super) async fn on_stt(&mut self, generation: u64, event: SttEvent) {
        if generation != self.stt_generation || self.stt_session.is_none() {
            return;
        }
        match event {
            SttEvent::Ready | SttEvent::SpeechStarted => {}
            SttEvent::Partial(text) => {
                // A partial that already reads like the Bot's own speech is
                // not shown; the final is checked again before it is sent.
                if !self.echo_guard.is_echo(&text, Instant::now()) {
                    self.send(text_frame(VoiceServerFrame::PartialTranscript { text }))
                        .await;
                }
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
        } else {
            self.fail_transcription().await;
        }
    }

    /// Sends the final transcript and hands the words to the Bot: a voice
    /// answer to a waiting Question, or an ordinary Message.
    async fn complete_utterance(&mut self, text: &str) {
        if self.echo_guard.is_echo(text, Instant::now()) {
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
