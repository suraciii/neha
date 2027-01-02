//! One conversation's live state: hydration and resync from the record,
//! speaker choice and safety bookkeeping, reply playback, and the record
//! events that move them.

use super::record_tail::{ScreenControlChange, screen_control_change, truncate_chars};
use super::*;

/// The most characters one spoken wait brief may carry.
const MAX_WAIT_BRIEF_CHARS: usize = 200;

/// One conversation's live state, owned by its socket loop.
pub(super) struct Conversation {
    pub(super) server: Arc<SpaceServer>,
    pub(super) account: Account,
    pub(super) credential: Credential,
    pub(super) chat: Id,
    pub(super) bot: Id,
    pub(super) bot_name: String,
    pub(super) stt: Option<SttPlan>,
    pub(super) tts: Option<TtsPlan>,
    /// The UI locale the Bot's own transition and card-brief prompts speak.
    pub(super) locale: Locale,
    /// The mode the client asked for; it drives the client's own gate.
    pub(super) mode: &'static str,
    /// The internal control-only screen session inherited from a native
    /// Talker when it switched to Cascade. Cascade keeps it until the screen
    /// is released or the whole voice conversation closes, so an engine
    /// switch never starts the control reconnect grace.
    pub(super) voice_screen_session: Option<String>,
    /// The sink registration drops before the session slot so no caller
    /// observing a free slot can ever see a closing conversation's voice sink.
    pub(super) _registration: VoiceRegistration,
    pub(super) _slot: SessionSlot,
    /// The writer's queue; an error ends the loop.
    pub(super) out: mpsc::Sender<Message>,
    /// The last state sent, so an unchanged state is not repeated.
    pub(super) state: Option<&'static str>,
    /// The channel the Model adapter and the transcription session report
    /// through; a text delta may never wait, so it is unbounded.
    pub(super) events: mpsc::UnboundedSender<LoopEvent>,
    /// Audio chunks wait behind this bound, so a slow reader slows the
    /// Providers instead of growing the queue.
    pub(super) audio: mpsc::Sender<AudioEvent>,
    /// Bumped whenever playback stops (a barge-in or an explicit stop_work);
    /// a task of an older epoch stops and its late reports are dropped.
    pub(super) epoch: watch::Sender<u64>,
    /// The sentences being synthesized.
    pub(super) synthesizing: usize,
    /// The in-flight synthesis tasks by sequence number, aborted when playback
    /// stops, on a Provider restart, or on conversation close.
    pub(super) tts_tasks: HashMap<u32, AbortHandle>,
    /// Sentences whose synthesis task was aborted on a Provider restart;
    /// a Done that was already queued for one is ignored so it cannot free a
    /// slot a second time.
    pub(super) aborted_tts: BTreeSet<u32>,
    /// The active CosyVoice turn; one socket serves every sentence until the
    /// speaker turn ends or playback stops.
    pub(super) tts_turn: Option<TtsTurn>,
    /// Sentences fed to the turn and not yet Done.
    pub(super) tts_turn_seqs: BTreeSet<u32>,
    /// A RunStep paused the turn's task; the socket stays open for the next
    /// text.
    pub(super) tts_pause_pending: bool,
    /// The speaker turn has no more speech: close the turn after every
    /// queued sentence was fed and finished.
    pub(super) tts_end_pending: bool,
    /// Whether the client advertised that it can decode MP3 audio.
    pub(super) allow_mp3: bool,
    /// The audio container the client was last told the binary stream uses.
    pub(super) tts_format: SpeechAudioFormat,
    /// This reply overflowed the queued-audio bound; its tail was dropped
    /// and a notice was queued, so its later sentences are suppressed.
    pub(super) truncated_speech: bool,
    /// The reply Run that was truncated, when known.
    pub(super) truncated_owner: Option<Id>,
    /// Whether a realtime transcription attempt already failed in this
    /// conversation; the recording endpoint serves the rest of it.
    pub(super) stt_fallback: bool,
    /// Whether raw hands-free audio entered continuous streaming: one
    /// persistent upstream-VAD session drives every utterance.
    pub(super) stt_continuous: bool,
    /// The rolling audio kept while no utterance records, so a speech start
    /// can claim the audio before it and the fallback has a usable window.
    pub(super) stt_prebuffer: Vec<u8>,
    /// Whether another Provider speech start arrived while the current
    /// utterance still recorded; it opens as soon as that utterance ends.
    pub(super) stt_pending_speech: bool,
    pub(super) stt_session: Option<RealtimeSttSession>,
    /// The in-flight recording-endpoint transcription, aborted when the
    /// utterance is cancelled or the conversation closes.
    pub(super) stt_task: Option<AbortHandle>,
    /// The in-flight realtime transcription handshake, so a stop, barge-in,
    /// stop_work, or conversation close can cancel it instead of awaiting the
    /// socket.
    pub(super) stt_open_task: Option<AbortHandle>,
    /// Whether the current utterance's original quota reservation was
    /// replaced when the conversation switched to its HTTP fallback target;
    /// the fallback must then admit its own meter before the WAV request.
    pub(super) fallback_unreserved: bool,
    /// Invalidates a transcription result or handshake that belongs to an
    /// earlier utterance or a closed fallback attempt.
    pub(super) stt_generation: u64,
    pub(super) utterance: Utterance,
    /// Whether `stop` committed the utterance and the loop waits for its
    /// final text.
    pub(super) finalizing: bool,
    /// The prose filter and sentence splitter that turn a streamed reply into
    /// sentences to speak.
    pub(super) spoken: SpokenStream,
    /// The recent spoken sentences and the client's AEC state.
    pub(super) echo_guard: EchoGuard,
    pub(super) speech: Speech,
    /// The Runs of this Chat the conversation follows.
    pub(super) runs: HashMap<Id, RunTrack>,
    /// The one Run whose text the conversation speaks. Other active Runs are
    /// still tracked for waits and barge-in, but their words cannot interleave
    /// with the reply the person is hearing.
    pub(super) speak_run: Option<Id>,
    /// Completed replies of eligible Runs that were not the speaker when they
    /// finished; the scheduler replays them once their turn comes.
    pub(super) retired_replies: VecDeque<(Id, String)>,
    /// One entry per Run waiting on the screen; resolving one never hides
    /// another, and any remaining wait keeps voice replies and barge-in
    /// fail-closed.
    pub(super) waiting: WaitSet,
    /// How the followed Runs ended, told once the speech drains.
    pub(super) run_outcome: Option<RunStatus>,
    /// Runs an explicit `stop_work` asked to stop, stopped in order at the
    /// next turn.
    pub(super) pending_stops: Vec<Id>,
    /// The tool whose action runs long enough to be announced.
    pub(super) working_tool: Option<String>,
    /// Whether the working timer already announced the current tool, so the
    /// timer disarms until a new working period starts.
    pub(super) working_announced: bool,
    /// Whether this turn already spoke its one long-tool transition.
    pub(super) working_spoken: bool,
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
        if let Some(turn) = self.tts_turn.take() {
            turn.abort();
        }
    }
}

impl Conversation {
    /// Sends one frame to the listener; false when the writer is gone.
    pub(super) async fn send(&self, frame: Message) -> bool {
        self.out.send(frame).await.is_ok()
    }

    /// Tells the listener the conversation's state, when it changed.
    pub(super) async fn set_state(&mut self, state: &'static str, detail: Option<String>) {
        if self.state == Some(state) && detail.is_none() {
            return;
        }
        self.force_state(state, detail).await;
    }

    /// Whether the working timer should run for the current tool.
    pub(super) fn working_wanted(&self) -> bool {
        self.working_tool.is_some()
            && !self.working_announced
            && !self.utterance.recording
            && !self.finalizing
    }

    /// Returns to listening unless a screen wait still holds the
    /// conversation, in which case the Dock keeps waiting.
    pub(super) async fn settle_listening(&mut self) {
        if self.waiting.is_empty() {
            self.set_state("listening", None).await;
        } else {
            self.set_state("waiting", None).await;
        }
    }

    /// Acknowledges an utterance whose transcription produced no words. The
    /// client uses this to release its next-utterance gate even though there
    /// is no transcript to show or send.
    pub(super) async fn acknowledge_empty_transcript(&mut self) {
        self.send(text_frame(VoiceServerFrame::TranscriptEmpty))
            .await;
    }

    /// Restores the Chat's active Runs and screen waits before the socket
    /// says it is ready. A reconnect during an Approval, Vault request,
    /// takeover, or Question must not look like an empty Chat and send a new
    /// Message while the first Run still waits.
    pub(super) fn hydrate_record_state(&mut self) -> bool {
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
    ///
    /// A screen the listener's account already holds (including through
    /// another Bot on a shared Local Computer) is announced too, so an engine
    /// switch or reconnect does not leave the client's control bar absent.
    pub(super) async fn announce_hydrated_waits(&mut self) {
        let controlled = {
            let context = self.server.command_context();
            crate::commands::screen_control_snapshot(
                &context.workspace_env(),
                self.account.id,
                self.bot,
            )
            .is_some_and(|snapshot| snapshot.controlled)
        };
        if controlled {
            self.send(text_frame(VoiceServerFrame::ScreenControl {
                controlled: true,
                open_screen: false,
            }))
            .await;
        }
        if self.waiting.is_empty() {
            return;
        }
        let frames: Vec<VoiceServerFrame> = self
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

    /// Closes the internal screen-control session inherited from a native
    /// Talker when this conversation ends while it still holds the screen.
    pub(super) async fn close_voice_screen_control(&mut self) {
        if let Some(session) = self.voice_screen_session.take() {
            crate::commands::close_voice_control(&self.server, self.account.id, &session).await;
        }
    }

    /// The current Bot's Home Computer when it is a Local Computer (whose
    /// physical screen is shared across Bots on that machine). Shared Hosted
    /// Computers isolate screens per Bot, so they return `None`.
    fn shared_local_computer(&self) -> Option<Id> {
        let state = self.server.state.read().ok()?;
        let computer_id = state.bots.get(&self.bot)?.computer;
        let computer = state.computers.get(&computer_id)?;
        (computer.kind == "local").then_some(computer_id)
    }

    /// Returns whether the `voice_realtime` experimental feature is still
    /// enabled for this session's Account.
    pub(super) fn voice_realtime_enabled(&self) -> bool {
        let context = self.server.command_context();
        crate::commands::authority::evaluate_flag(
            context.state(),
            &context.deployment_flags(),
            neha::flags::FeatureFlag::VoiceRealtime,
            &self.account,
        )
        .enabled
    }

    /// Rebuilds the safety state after the internal event bus dropped
    /// events. The projected state is authoritative: any active wait is
    /// restored before the next transcript can be sent, and an ended Run is
    /// retired so the conversation cannot hang on stale bookkeeping.
    pub(super) async fn resync_record_state(&mut self) -> bool {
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
        self.note_speaker(self.speak_run);
        if let Some(owner) = previous_speaker.filter(|owner| Some(*owner) != self.speak_run) {
            // The speaker ended while the bus was lagging; finish the
            // sentence it had already streamed, then give the next Run a
            // fresh spoken stream.
            self.flush_sentences(owner);
            self.spoken.reset();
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
        self.working_announced = false;
        self.waiting = WaitSet::default();
        for (waiting, summary) in waits {
            self.waiting.insert(waiting, summary);
        }
        self.promote_speaker();
        if !self.waiting.is_empty() {
            let frames: Vec<VoiceServerFrame> = self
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
        if self.state == Some("speaking") && self.waiting.is_empty() {
            self.settle().await;
        }
        true
    }

    /// Looks up a Run that left Hot state while the record-event bus was
    /// lagging, so its real terminal status is not replaced with a guessed
    /// success. Missing history is reported as unknown, never success.
    async fn terminal_run_status(&self, run: Id) -> Option<RunStatus> {
        let batch = self.server.store.reader().runs_by_ids(&[run]).await.ok()?;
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
    pub(super) fn sync_safety_state(&mut self) -> Option<Vec<VoiceServerFrame>> {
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
        self.note_speaker(self.speak_run);
        if let Some(owner) = previous_speaker.filter(|owner| Some(*owner) != self.speak_run) {
            self.flush_sentences(owner);
            self.spoken.reset();
        }
        let mut frames: Vec<VoiceServerFrame> = Vec::new();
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
                self.mark_cosyvoice_flush(false);
                self.flush_sentences(run);
                self.spoken.reset();
                self.speak_run = None;
            } else {
                self.speak_run = None;
            }
        }
        let mut replayed = false;
        loop {
            if let Some((owner, text)) = self.retired_replies.pop_front() {
                if !text.trim().is_empty() {
                    let before = self.speech.next_seq;
                    self.note_speaker(Some(owner));
                    self.spoken.reset();
                    let sentences = self.spoken.push(&text);
                    for sentence in sentences {
                        self.enqueue_reply_sentence(sentence, owner);
                    }
                    for sentence in self.spoken.finish() {
                        self.enqueue_reply_sentence(sentence, owner);
                    }
                    self.spoken.reset();
                    replayed |= self.speech.next_seq > before;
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
            self.note_speaker(Some(next));
            let text = self
                .runs
                .get_mut(&next)
                .map(|track| std::mem::take(&mut track.deferred_text))
                .unwrap_or_default();
            self.spoken.reset();
            let sentences = self.spoken.push(&text);
            for sentence in sentences {
                self.enqueue_reply_sentence(sentence, next);
            }
            self.speak_run = Some(next);
            break;
        }
        if replayed {
            self.mark_cosyvoice_flush(self.speak_run.is_none());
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
    pub(super) async fn force_state(&mut self, state: &'static str, detail: Option<String>) {
        self.state = Some(state);
        self.send(text_frame(VoiceServerFrame::State {
            state: state.to_owned(),
            detail,
        }))
        .await;
    }

    /// Sends one error frame, logging only its category.
    pub(super) async fn error(&self, code: &str, message: &str) {
        self.error_with_scope(code, message, false).await;
    }

    /// Reports an error that ends the current utterance's transcription; the
    /// client may release its next-utterance gate on it.
    pub(super) async fn utterance_error(&self, code: &str, message: &str) {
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
        self.send(text_frame(VoiceServerFrame::Error {
            code: code.to_owned(),
            message: message.to_owned(),
            utterance: utterance.then_some(true),
            start_refused: None,
        }))
        .await;
    }

    /// Refuses a new `start` while the previous utterance's transcription is
    /// still pending. The client aborts only the local utterance it just
    /// opened; the original gate opens on its own final/error/empty frame.
    pub(super) async fn refuse_start(&self, message: &str) {
        tracing::warn!(
            target: "neha::voice",
            event = "voice.session.error",
            chat_id = %self.chat,
            bot_id = %self.bot,
            code = "bad_request",
            "the voice conversation refused a start while transcribing"
        );
        self.send(text_frame(VoiceServerFrame::Error {
            code: "bad_request".to_owned(),
            message: message.to_owned(),
            utterance: None,
            start_refused: Some(true),
        }))
        .await;
    }

    /// Tells one synthesis failure, when it is one to tell.
    async fn tell(&self, failure: &TtsFailure) {
        if let Some((code, message)) = failure.frame() {
            self.error(code, &message).await;
        }
    }

    /// Runs one command as the signed-in Account and wakes the Bots it queued.
    pub(super) async fn execute(&self, call: CommandCall) -> Result<Outcome, ApiError> {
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
    pub(super) async fn on_loop_event(&mut self, event: LoopEvent) {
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

    /// Feeds one text delta of a followed Run to the sentence splitter and
    /// queues what it completes.
    async fn on_delta(&mut self, run: Id, text: &str) {
        if self.speak_run == Some(run) {
            self.working_tool = None;
            self.working_announced = false;
            if self.truncation_suppresses(run) {
                return;
            }
            self.prewarm_tts_turn();
            let sentences = self.spoken.push(text);
            for sentence in sentences {
                self.enqueue_reply_sentence(sentence, run);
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
        if self.truncated_owner == Some(run) {
            self.clear_truncated_speech();
        }
        if self.speak_run != Some(run) {
            if let Some(track) = self.runs.get_mut(&run) {
                track.deferred_text.clear();
            }
            return;
        }
        self.spoken.reset();
        let dropped = self.speech.drop_unsent_for(run);
        let mut turn_drops = BTreeSet::new();
        for seq in dropped {
            if self.tts_turn_seqs.remove(&seq) {
                self.synthesizing = self.synthesizing.saturating_sub(1);
                self.aborted_tts.insert(seq);
                turn_drops.insert(seq);
            } else if let Some(task) = self.tts_tasks.remove(&seq) {
                task.abort();
                self.aborted_tts.insert(seq);
                self.synthesizing = self.synthesizing.saturating_sub(1);
            }
        }
        if !turn_drops.is_empty()
            && let Some(turn) = &self.tts_turn
        {
            turn.drop_seqs(turn_drops);
        }
        self.pump();
    }

    /// Queues one sentence for speech after a light Markdown cleanup.
    fn enqueue_sentence(&mut self, sentence: String, owner: Id) {
        let Some(clean) = spoken_sentence(&sentence) else {
            return;
        };
        self.speech.push(clean, owner);
    }

    /// Queues one reply sentence unless this reply was already truncated and
    /// its tail must stay silent.
    fn enqueue_reply_sentence(&mut self, sentence: String, owner: Id) {
        if self.truncation_suppresses(owner) {
            return;
        }
        self.enqueue_sentence(sentence, owner);
    }

    /// Whether the reply of `owner` already overflowed its audio buffer.
    fn truncation_suppresses(&self, owner: Id) -> bool {
        truncation_suppresses_reply(self.truncated_speech, self.truncated_owner, owner)
    }

    /// Forgets that the previous reply was truncated, starting with a new one.
    pub(super) fn clear_truncated_speech(&mut self) {
        self.truncated_speech = false;
        self.truncated_owner = None;
    }

    /// Clears truncation state when the speaking Run changed to another reply.
    fn note_speaker(&mut self, speaker: Option<Id>) {
        if speaker.is_some() && self.truncated_owner != speaker {
            self.clear_truncated_speech();
        }
    }

    /// Speaks the sentence still buffering once the text before it is
    /// complete.
    fn flush_sentences(&mut self, owner: Id) {
        for sentence in self.spoken.finish() {
            self.enqueue_reply_sentence(sentence, owner);
        }
        self.pump();
    }

    /// Starts synthesizing queued sentences: HTTP spawns one task per
    /// sentence, while a CosyVoice turn receives every due sentence in order.
    fn pump(&mut self) {
        let Some((target, wire, voice, negotiated)) = self.tts.as_ref().map(|plan| {
            (
                plan.target.clone(),
                plan.wire,
                plan.voice.clone(),
                plan.format.clone(),
            )
        }) else {
            return;
        };
        if wire == TtsWire::Cosyvoice {
            self.pump_cosyvoice_turn();
            return;
        }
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
                voice: voice.clone(),
                negotiated: negotiated.clone(),
                allow_mp3: self.allow_mp3,
                text,
                seq,
                epoch: *self.epoch.borrow(),
                epoch_rx: self.epoch.subscribe(),
                audio: self.audio.clone(),
            });
            self.tts_tasks.insert(seq, task);
        }
    }

    /// Starts a turn's connection early when a speaker reply begins.
    fn prewarm_tts_turn(&mut self) {
        self.clear_stale_tts_turn();
        if !self
            .tts
            .as_ref()
            .is_some_and(|plan| plan.wire == TtsWire::Cosyvoice)
        {
            return;
        }
        if self.tts_turn.as_ref().is_some_and(|turn| turn.ending) {
            return;
        }
        self.ensure_tts_turn(true);
    }

    /// Creates the turn for this speaker, optionally connecting its task
    /// before the first sentence is known.
    fn ensure_tts_turn(&mut self, prewarm: bool) {
        self.clear_stale_tts_turn();
        if self.tts_turn.is_some() {
            return;
        }
        let Some(plan) = self.tts.as_ref() else {
            return;
        };
        if plan.wire != TtsWire::Cosyvoice {
            return;
        }
        let turn = spawn_tts_turn(TtsTurnConfig {
            server: Arc::clone(&self.server),
            account: self.account.id,
            chat: self.chat,
            bot: self.bot,
            bot_name: self.bot_name.clone(),
            target: plan.target.clone(),
            voice: plan.voice.clone(),
            negotiated: plan.format.clone(),
            allow_mp3: self.allow_mp3,
            epoch: *self.epoch.borrow(),
            epoch_rx: self.epoch.subscribe(),
            audio: self.audio.clone(),
        });
        if prewarm {
            turn.prewarm();
        }
        self.tts_turn = Some(turn);
    }

    /// Feeds every due sentence to the CosyVoice turn and flushes a pending
    /// pause or end once no queued sentence remains unstarted.
    fn pump_cosyvoice_turn(&mut self) {
        self.clear_stale_tts_turn();
        if self.tts_turn.as_ref().is_some_and(|turn| turn.ending) {
            return;
        }
        let due: Vec<(u32, String)> = self.speech.due(usize::MAX).collect();
        if due.is_empty() {
            if self.tts_turn.is_none() {
                self.tts_pause_pending = false;
                self.tts_end_pending = false;
                return;
            }
            self.flush_tts_turn_flags();
            return;
        }
        self.ensure_tts_turn(false);
        for (seq, text) in due {
            self.speech.start(seq);
            self.synthesizing += 1;
            self.tts_turn_seqs.insert(seq);
            if let Some(turn) = &self.tts_turn {
                turn.sentence(seq, text);
            }
        }
        self.flush_tts_turn_flags();
    }

    /// Drops a turn whose playback epoch was superseded by a barge-in or
    /// stop_work; its task already returned and closed its socket.
    fn clear_stale_tts_turn(&mut self) {
        let current = *self.epoch.borrow();
        if self
            .tts_turn
            .as_ref()
            .is_some_and(|turn| turn.epoch != current)
        {
            self.tts_turn = None;
            self.tts_turn_seqs.clear();
            self.tts_pause_pending = false;
            self.tts_end_pending = false;
        }
    }

    /// Marks the active CosyVoice turn to finish its current task (or close
    /// the turn when `end` is true) once every queued sentence has been fed.
    fn mark_cosyvoice_flush(&mut self, end: bool) {
        if self
            .tts
            .as_ref()
            .is_some_and(|plan| plan.wire == TtsWire::Cosyvoice)
        {
            if end {
                self.tts_end_pending = true;
            } else {
                self.tts_pause_pending = true;
            }
        }
    }

    /// Sends the pending Pause or End only after every queued sentence was
    /// fed to the turn.
    fn flush_tts_turn_flags(&mut self) {
        if self.tts_turn.as_ref().is_some_and(|turn| turn.ending) {
            return;
        }
        if self.speech.due(1).next().is_some() {
            return;
        }
        if self.tts_end_pending {
            self.tts_pause_pending = false;
            self.tts_end_pending = false;
            if let Some(turn) = self.tts_turn.as_mut() {
                turn.end();
            }
        } else if self.tts_pause_pending {
            self.tts_pause_pending = false;
            if let Some(turn) = self.tts_turn.as_ref() {
                turn.pause();
            }
        }
    }

    /// Handles audio, or the end, of one sentence being synthesized.
    pub(super) async fn on_audio(&mut self, event: AudioEvent) {
        let current = *self.epoch.borrow();
        match event {
            AudioEvent::Chunk {
                epoch,
                seq,
                bytes,
                format,
            } => {
                if epoch != current || bytes.is_empty() {
                    return;
                }
                let is_head = self
                    .speech
                    .head
                    .as_ref()
                    .is_some_and(|head| head.seq == seq);
                if is_head {
                    if let Some(head) = self.speech.head.as_mut() {
                        head.format = format;
                    }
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
                    self.send_audio_chunk(seq, bytes, format).await;
                } else {
                    let dropped = self.speech.buffer(seq, bytes, format);
                    if !dropped.is_empty() {
                        self.on_speech_truncated(dropped);
                    }
                    // The head sentence may not have been chosen yet: the
                    // first audio of the next sentence starts its streaming
                    // announcement instead of waiting for its final chunk.
                    self.advance().await;
                }
            }
            AudioEvent::Done { epoch, seq, result } => {
                // A completion from an older generation must not free a slot
                // of the current one: stopping playback already reset the
                // count, and late old tasks may finish after new sentences
                // started.
                if epoch != current {
                    return;
                }
                if self.aborted_tts.remove(&seq) {
                    // A Provider restart already freed this slot when it
                    // aborted the task; a Done that was already queued must
                    // not free a second one.
                    return;
                }
                if !self.tts_turn_seqs.remove(&seq) {
                    self.tts_tasks.remove(&seq);
                }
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
            AudioEvent::TurnEnded { epoch } => {
                if epoch != current {
                    return;
                }
                if let Some(turn) = self.tts_turn.take() {
                    drop(turn);
                }
                let leftover = self.tts_turn_seqs.len();
                self.tts_turn_seqs.clear();
                self.synthesizing = self.synthesizing.saturating_sub(leftover);
                self.pump();
                self.settle().await;
            }
        }
    }

    /// Tells the client a sentence started; its text is remembered by the
    /// Space's echo guard as the reference for what the microphone may hear.
    async fn announce(&mut self, seq: u32, text: &str) {
        // Trailing speech of an earlier reply must not hide a wait that has
        // already arrived: the listener still answers on screen.
        if self.waiting.is_empty() {
            self.set_state("speaking", None).await;
        }
        self.echo_guard
            .remember(text, self.server.plane.clock().monotonic_now());
        self.send(text_frame(VoiceServerFrame::Speaking {
            seq,
            text: text.to_owned(),
        }))
        .await;
    }

    /// Sends one audio chunk, announcing a format switch immediately before
    /// the first binary frame in the new format.
    async fn send_audio_chunk(&mut self, seq: u32, bytes: Vec<u8>, format: SpeechAudioFormat) {
        if self.tts_format != format {
            self.tts_format = format;
            self.send(text_frame(VoiceServerFrame::AudioFormat {
                format: format.as_str().to_owned(),
            }))
            .await;
        }
        self.send(audio_frame(seq, bytes)).await;
    }

    /// Handles the tail of a reply dropped by queued-audio backpressure:
    /// cancels its started tasks, releases their unrecorded reservations, and
    /// queues the localized notice after the preserved prefix.
    fn on_speech_truncated(&mut self, dropped: Vec<DroppedSentence>) {
        if dropped.is_empty() {
            return;
        }
        let owner = truncated_reply_owner(self.speak_run, &dropped)
            .or(self.truncated_owner)
            .unwrap_or_default();
        let already_noticed = self.speech.notice_pending();
        self.truncated_speech = true;
        self.truncated_owner = Some(owner);
        let mut turn_drops = BTreeSet::new();
        for sentence in &dropped {
            if !sentence.started {
                continue;
            }
            if self.tts_turn_seqs.remove(&sentence.seq) {
                self.synthesizing = self.synthesizing.saturating_sub(1);
                self.aborted_tts.insert(sentence.seq);
                turn_drops.insert(sentence.seq);
            } else if let Some(task) = self.tts_tasks.remove(&sentence.seq) {
                task.abort();
                self.aborted_tts.insert(sentence.seq);
                self.synthesizing = self.synthesizing.saturating_sub(1);
            }
        }
        if !turn_drops.is_empty()
            && let Some(turn) = &self.tts_turn
        {
            turn.drop_seqs(turn_drops);
        }
        tracing::info!(
            target: "neha::voice",
            event = "voice.session.speech_truncated",
            chat_id = %self.chat,
            dropped = dropped.len(),
            owner = %owner,
            "the spoken reply exceeded its audio buffer; the tail was truncated"
        );
        if !already_noticed && let Some(notice) = spoken_sentence(truncation_notice(self.locale)) {
            self.speech.push_notice(notice, owner);
            self.mark_cosyvoice_flush(self.speak_run.is_none());
        }
        self.pump();
    }

    /// Ends the sentence being sent: a sentence that produced audio ends
    /// with `audio_end`; one that produced none is told or skipped.
    async fn finish_head(&mut self, seq: u32, result: Result<(), TtsFailure>) {
        let announced = self.speech.head.as_ref().is_some_and(|head| head.announced);
        if announced {
            self.send(text_frame(VoiceServerFrame::AudioEnd { seq }))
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
            let format = pending.format;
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
                    format,
                    announced: false,
                });
                break;
            }
            self.announce(next, &pending.text).await;
            for chunk in pending.chunks {
                self.send_audio_chunk(next, chunk, format).await;
            }
            if pending.done {
                self.send(text_frame(VoiceServerFrame::AudioEnd { seq: next }))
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
                    format,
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
                self.send(text_frame(VoiceServerFrame::Done)).await;
                self.set_state("listening", None).await;
            } else {
                self.run_outcome = Some(outcome);
            }
        } else if self.state == Some("speaking") && self.waiting.is_empty() {
            self.settle_speaking().await;
        }
    }

    /// Picks the state after speech drains with no wait open: an active Run
    /// keeps working (or continues thinking), while no active Run returns to
    /// listening even if a cancelled Run left no outcome to settle.
    async fn settle_speaking(&mut self) {
        if !self.runs_hold() {
            self.set_state("listening", None).await;
            return;
        }
        if let Some(tool) = self.working_tool.clone() {
            // A tool that started while this turn was still speaking has not
            // spoken its transition yet: re-arm the timer for after the speech
            // drains. A transition that already played keeps the timer disarmed
            // so the working frame is not repeated.
            self.working_announced = self.working_spoken;
            // The speech ended while its tool still runs: the listener is back
            // to working, not thinking.
            self.set_state("working", Some(tool)).await;
        } else {
            self.set_state("thinking", None).await;
        }
    }

    /// Handles one record event of the Space, following this Chat's Runs.
    pub(super) async fn on_record_event(&mut self, event: Arc<Event>) {
        if event.kind == EventKind::ScreenControl {
            let shared_local_computer = self.shared_local_computer();
            if let Some(change) =
                screen_control_change(&event, self.bot, self.account.id, shared_local_computer)
            {
                self.apply_screen_control_change(change).await;
            }
            return;
        }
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
                    self.note_speaker(Some(run));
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
                    self.note_speaker(Some(run));
                }
            }
            EventKind::ActionStarted if tracked => {
                if let Some(track) = self.runs.get_mut(&run) {
                    track.actions = track.actions.saturating_add(1);
                }
                if self.speak_run == Some(run) {
                    self.working_tool = str_at(&event.data, "tool");
                    self.working_announced = false;
                }
            }
            EventKind::ActionFinished if tracked => {
                let remaining = self.runs.get_mut(&run).map(|track| {
                    track.actions = track.actions.saturating_sub(1);
                    track.actions
                });
                if remaining == Some(0) && self.speak_run == Some(run) {
                    self.working_tool = None;
                    self.working_announced = false;
                    if self.state == Some("working") && self.waiting.is_empty() {
                        self.set_state("thinking", None).await;
                    }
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
                let multi = event.data["input"]["multi"].as_bool().unwrap_or(false);
                let Some(question) = id_at(&event.data, "question") else {
                    return;
                };
                {
                    let Ok(state) = self.server.state.read() else {
                        return;
                    };
                    let Some(run_view) = state.runs.get(&run) else {
                        return;
                    };
                    if !question_answerable_by_voice(&state, run_view) {
                        return;
                    }
                }
                let track = self.runs.entry(run).or_default();
                if self.speak_run.is_none() && track.eligible && !track.quiet {
                    self.speak_run = Some(run);
                    self.note_speaker(Some(run));
                }
                self.begin_wait(
                    Waiting::Question {
                        run,
                        question,
                        options,
                        multi,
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
                let reason = event.data.get("reason").and_then(|value| {
                    serde_json::from_value::<neha::record::RunWaitReason>(value.clone()).ok()
                });
                if reason == Some(neha::record::RunWaitReason::Control) {
                    // The listener holds the screen: the Run pauses without a
                    // wait card and the microphone stays live. A takeover card
                    // for this Run is settled by the claim.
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
                        self.note_speaker(Some(run));
                    }
                } else {
                    let summary = str_at(&event.data, "text")
                        .unwrap_or_else(|| "The Bot waits for the screen.".to_owned());
                    self.begin_wait(Waiting::ControlRequest { run }, summary)
                        .await;
                }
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
                    self.note_speaker(Some(run));
                }
                if self.waiting.is_empty() && self.run_outcome.is_some() {
                    self.settle().await;
                }
            }
            // A step that ends on tool calls, or a Run that ends, completes
            // the text before it: the unfinished sentence is spoken too.
            EventKind::RunStep if tracked && self.speak_run == Some(run) => {
                self.mark_cosyvoice_flush(false);
                self.flush_sentences(run);
            }
            EventKind::RunFinished => {
                let Some(track) = self.runs.remove(&run) else {
                    return;
                };
                let was_speaker = self.speak_run == Some(run);
                if was_speaker {
                    self.speak_run = None;
                    self.mark_cosyvoice_flush(true);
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
                    self.working_announced = false;
                    match status {
                        // A stop from the Chat, or an explicit stop_work that
                        // already said it: nothing to tell, back to listening.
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

    /// Applies one listener-visible screen-control change and tells the client.
    ///
    /// A claimed screen that names another session means our account's control
    /// moved away from the session this conversation inherited, so that
    /// session is no longer ours to release. A release, expiry, or move of our
    /// own session ends it: the server may already have closed it, and
    /// closing an ended session is idempotent.
    async fn apply_screen_control_change(&mut self, change: ScreenControlChange) {
        if change.controlled {
            if self.voice_screen_session.as_deref() != change.session.as_deref() {
                self.close_voice_screen_control().await;
            }
        } else if self.voice_screen_session.as_deref() == change.session.as_deref() {
            self.close_voice_screen_control().await;
        }
        self.send(text_frame(VoiceServerFrame::ScreenControl {
            controlled: change.controlled,
            open_screen: false,
        }))
        .await;
    }

    /// Tells the listener what the Bot waits for and that only the screen
    /// answers it, except for a Question.
    async fn begin_wait(&mut self, waiting: Waiting, summary: String) {
        let kind = waiting.kind();
        let owner = waiting_run(&waiting);
        self.working_tool = None;
        self.working_announced = false;
        let frame = VoiceServerFrame::Waiting {
            kind: kind.to_owned(),
            summary: summary.clone(),
        };
        self.waiting.insert(waiting, summary.clone());
        self.send(text_frame(frame)).await;
        self.set_state("waiting", None).await;
        self.promote_speaker();
        // The screen owns the decision; the listener still hears what the
        // card asks in one spoken sentence. A Question is answerable by
        // voice, so its card is already the prompt.
        if let Some(brief) = wait_brief(self.locale, kind, &summary) {
            self.enqueue_sentence(brief, owner);
            self.mark_cosyvoice_flush(false);
            self.pump();
        }
    }

    /// A tool has run long enough: the listener hears the Bot is working and,
    /// once per turn, a short spoken transition.
    pub(super) async fn on_working_timer(&mut self) {
        // Never speak over the listener while they are recording or while the
        // utterance is being finalized; the timer re-arms once they finish.
        if self.utterance.recording || self.finalizing {
            return;
        }
        let Some(tool) = self.working_tool.clone() else {
            return;
        };
        if self.working_announced {
            return;
        }
        // The timer fires once per working period, whether or not the state
        // allows announcing it now.
        self.working_announced = true;
        if !matches!(self.state, Some("thinking" | "working" | "listening")) {
            return;
        }
        self.set_state("working", Some(tool)).await;
        if self.working_spoken {
            return;
        }
        let Some(owner) = self.speak_run else {
            return;
        };
        self.working_spoken = true;
        self.enqueue_sentence(working_transition(self.locale).to_owned(), owner);
        self.mark_cosyvoice_flush(false);
        self.pump();
    }
}

/// The one short sentence spoken while a long tool keeps running.
fn working_transition(locale: Locale) -> &'static str {
    match locale {
        Locale::English => "Still on it — one moment.",
        Locale::Chinese => "正在处理，稍等几秒。",
    }
}

/// The short sentence spoken after a reply's speech tail is truncated.
fn truncation_notice(locale: Locale) -> &'static str {
    match locale {
        Locale::English => "The details are in the chat.",
        Locale::Chinese => "详细内容已发在聊天里。",
    }
}

/// Chooses the reply whose tail was really dropped. When a new speaker has
/// already been promoted but none of its sentences were queued, the dropped
/// tail belongs to the last dropped reply, not to the new speaker.
fn truncated_reply_owner(speaker: Option<Id>, dropped: &[DroppedSentence]) -> Option<Id> {
    speaker
        .and_then(|speaker| {
            dropped
                .iter()
                .rev()
                .find(|sentence| sentence.owner == speaker)
        })
        .or_else(|| dropped.last())
        .map(|sentence| sentence.owner)
}

/// Whether a reply's later sentences must stay silent after its truncation.
fn truncation_suppresses_reply(truncated: bool, truncated_owner: Option<Id>, reply: Id) -> bool {
    truncated && truncated_owner == Some(reply)
}

/// The spoken brief of a wait the screen owns, or `None` for a Question.
fn wait_brief(locale: Locale, kind: &str, summary: &str) -> Option<String> {
    let brief = match (locale, kind) {
        (Locale::English, "approval") => format!("I need your approval: {summary}"),
        (Locale::English, "control_request") => {
            format!("I need you to take control: {summary}")
        }
        (Locale::Chinese, "approval") => format!("需要你的审批：{summary}"),
        (Locale::Chinese, "control_request") => {
            format!("需要你在卡片上控制屏幕：{summary}")
        }
        (_, "credential") => credential_brief(locale, summary),
        _ => return None,
    };
    Some(truncate_chars(&brief, MAX_WAIT_BRIEF_CHARS))
}

/// The credential wait's spoken brief, without repeating the engine's own
/// "The Bot needs a credential: {name}." wording.
fn credential_brief(locale: Locale, summary: &str) -> String {
    let summary = summary.trim();
    if let Some(name) = credential_name(summary) {
        return match locale {
            Locale::English => format!("I need a credential on the card: {name}."),
            Locale::Chinese => format!("请在卡片上提供凭证：{name}。"),
        };
    }
    if summary == "The Bot needs a credential." {
        return match locale {
            Locale::English => "I need a credential on the card.".to_owned(),
            Locale::Chinese => "请在卡片上提供凭证。".to_owned(),
        };
    }
    // Any other summary is kept whole so no information is lost.
    match locale {
        Locale::English => format!("I need a credential on the card: {summary}"),
        Locale::Chinese => format!("请在卡片上提供凭证：{summary}"),
    }
}

/// The credential name from the engine's standard credential summary, when
/// the summary has exactly that shape.
fn credential_name(summary: &str) -> Option<&str> {
    let name = summary.strip_prefix("The Bot needs a credential: ")?;
    let name = name.strip_suffix('.').unwrap_or(name).trim();
    (!name.is_empty()).then_some(name)
}

/// Cleans one streamed sentence for voice TTS, filtering out silent sentinels
/// like `NO_REPLY` so TTS never speaks internal control tokens aloud.
fn spoken_sentence(sentence: &str) -> Option<String> {
    let spoken = strip_inline(sentence);
    let spoken = spoken.trim();
    if spoken.is_empty() {
        return None;
    }
    let neha_loop::silent::FinalReply::Prose(clean) =
        neha_loop::silent::classify_final_reply(spoken, true)
    else {
        return None;
    };
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{
        DroppedSentence, Locale, spoken_sentence, truncated_reply_owner, truncation_notice,
        truncation_suppresses_reply, wait_brief, working_transition,
    };
    use neha::id::Id;

    #[test]
    fn a_queued_tail_does_not_misattribute_truncation_to_a_new_speaker() {
        let a = Id::new();
        let b = Id::new();
        let c = Id::new();
        let dropped = [
            DroppedSentence {
                seq: 2,
                started: true,
                owner: a,
            },
            DroppedSentence {
                seq: 3,
                started: true,
                owner: b,
            },
        ];
        let owner = truncated_reply_owner(Some(c), &dropped);
        assert_eq!(
            owner,
            Some(b),
            "A/B's queued tail belongs to the last dropped reply, not to the newly promoted C"
        );
        assert!(truncation_suppresses_reply(true, owner, b));
        assert!(
            !truncation_suppresses_reply(true, owner, c),
            "C's later prose must not be suppressed when none of C's sentences were dropped"
        );

        let mixed = [
            DroppedSentence {
                seq: 2,
                started: true,
                owner: a,
            },
            DroppedSentence {
                seq: 3,
                started: true,
                owner: c,
            },
            DroppedSentence {
                seq: 4,
                started: true,
                owner: b,
            },
        ];
        assert_eq!(
            truncated_reply_owner(Some(c), &mixed),
            Some(c),
            "when C also lost a sentence, the last dropped C sentence owns the truncation"
        );
        assert_eq!(
            truncated_reply_owner(
                None,
                &[
                    DroppedSentence {
                        seq: 1,
                        started: false,
                        owner: a,
                    },
                    DroppedSentence {
                        seq: 2,
                        started: false,
                        owner: b,
                    },
                ]
            ),
            Some(b)
        );
    }

    #[test]
    fn spoken_sentence_filters_no_reply_sentinel_and_keeps_prose() {
        assert_eq!(spoken_sentence("NO_REPLY"), None);
        assert_eq!(spoken_sentence("  NO_REPLY  "), None);
        assert_eq!(spoken_sentence("**NO_REPLY**"), None);
        assert_eq!(spoken_sentence("..."), None);
        assert_eq!(
            spoken_sentence("NO_REPLY Done checking."),
            Some("Done checking.".to_owned())
        );
        assert_eq!(
            spoken_sentence("All clear! NO_REPLY"),
            Some("All clear!".to_owned())
        );
        assert_eq!(
            spoken_sentence("Here is your **summary**."),
            Some("Here is your summary.".to_owned())
        );
        assert_eq!(
            spoken_sentence("The sentinel NO_REPLY means silence."),
            Some("The sentinel NO_REPLY means silence.".to_owned())
        );
    }

    #[test]
    fn the_conversations_own_prompts_follow_the_locale() {
        assert_eq!(
            working_transition(Locale::English),
            "Still on it — one moment."
        );
        assert_eq!(working_transition(Locale::Chinese), "正在处理，稍等几秒。");
        assert_eq!(
            truncation_notice(Locale::English),
            "The details are in the chat."
        );
        assert_eq!(truncation_notice(Locale::Chinese), "详细内容已发在聊天里。");

        assert_eq!(
            wait_brief(Locale::English, "approval", "Allow the shell command?"),
            Some("I need your approval: Allow the shell command?".to_owned())
        );
        assert_eq!(
            wait_brief(
                Locale::English,
                "credential",
                "The Bot needs a credential: GitHub token."
            ),
            Some("I need a credential on the card: GitHub token.".to_owned())
        );
        assert_eq!(
            wait_brief(
                Locale::Chinese,
                "credential",
                "The Bot needs a credential: GitHub token."
            ),
            Some("请在卡片上提供凭证：GitHub token。".to_owned())
        );
        assert_eq!(
            wait_brief(Locale::English, "credential", "The Bot needs a credential."),
            Some("I need a credential on the card.".to_owned())
        );
        assert_eq!(
            wait_brief(Locale::English, "credential", "the Vault entry for Git"),
            Some("I need a credential on the card: the Vault entry for Git".to_owned()),
            "an unrecognized summary is kept whole"
        );
        assert_eq!(
            wait_brief(Locale::English, "control_request", "Share the screen?"),
            Some("I need you to take control: Share the screen?".to_owned())
        );
        assert_eq!(
            wait_brief(Locale::Chinese, "approval", "Allow the shell command?"),
            Some("需要你的审批：Allow the shell command?".to_owned())
        );
        assert_eq!(
            wait_brief(Locale::Chinese, "control_request", "Share the screen?"),
            Some("需要你在卡片上控制屏幕：Share the screen?".to_owned())
        );
        assert_eq!(
            wait_brief(Locale::English, "question", "Which one?"),
            None,
            "a Question is answerable by voice and adds no spoken brief"
        );

        let long_summary = "run a very long shell command with many arguments ".repeat(20);
        for (locale, kind) in [
            (Locale::English, "approval"),
            (Locale::English, "control_request"),
            (Locale::Chinese, "approval"),
        ] {
            let brief = wait_brief(locale, kind, &long_summary).expect("a brief");
            assert!(
                brief.chars().count() <= 200,
                "{kind} brief has {} characters",
                brief.chars().count()
            );
            assert!(brief.ends_with('…'), "{brief}");
        }
    }
}
