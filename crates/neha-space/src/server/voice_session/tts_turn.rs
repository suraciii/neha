//! One CosyVoice synthesis turn: a persistent socket and task per speaker
//! turn, sentence mapping, per-sentence billing, and HTTP fallback.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Mutex as StdMutex;

use super::tts::{Billing, speak_http};
use super::*;
use tokio::sync::Notify;

/// How many characters of a provider sentence text can be ignored when
/// comparing it with the server's queued sentences.
fn map_chars(text: &str) -> Vec<char> {
    text.chars()
        .filter(|character| !character.is_whitespace())
        .collect()
}

/// One queued sentence the Provider may translate into one or more of its
/// own sentences.
#[derive(Debug)]
struct MapEntry {
    seq: u32,
    text: String,
    /// The text without whitespace, for provider text comparison.
    chars: Vec<char>,
    /// How many normalized characters of this server sentence are covered.
    offset: usize,
    /// Dropped by a restart; its audio and completion are ignored.
    dropped: bool,
}

/// The provider sentence currently between `sentence-begin` and its end.
#[derive(Debug)]
struct OpenSentence {
    /// The Provider's sentence index, when it sent a beginning event.
    index: Option<u32>,
    /// The first server sentence the Provider is reading for this sentence.
    primary: Option<u32>,
    /// The text from `sentence-begin`, used when the end repeats none.
    begin_text: Option<String>,
}

/// One server sentence removed from the map by a provider sentence end.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct MapDone {
    pub(super) seq: u32,
    pub(super) dropped: bool,
}

/// What one provider sentence end settled.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct MapEnd {
    /// The server sentence the Provider sentence's audio belongs to.
    pub(super) primary: Option<u32>,
    /// Server sentences whose text is now fully covered, oldest first.
    pub(super) completed: Vec<MapDone>,
    /// The Provider text was missing or did not match; strict order served.
    pub(super) mismatch: bool,
}

/// One server sentence still waiting for its provider text to complete.
#[derive(Debug)]
pub(super) struct MapPending {
    pub(super) seq: u32,
    pub(super) text: String,
    pub(super) dropped: bool,
}

/// Maps Provider sentence events onto the server's queued sentence sequence.
///
/// Provider sentences can merge several server sentences into one audio
/// sentence, or split one server sentence into several. Whitespace is
/// ignored while matching; punctuation and case are kept. Any missing or
/// mismatched text falls back to strict one-provider-sentence-per-server-
/// sentence order without aborting the turn.
#[derive(Debug, Default)]
pub(super) struct SentenceMap {
    pending: VecDeque<MapEntry>,
    open: Option<OpenSentence>,
}

impl SentenceMap {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Queues one server sentence that was sent to the Provider.
    pub(super) fn push(&mut self, seq: u32, text: String) {
        let chars = map_chars(&text);
        self.pending.push_back(MapEntry {
            seq,
            text,
            chars,
            offset: 0,
            dropped: false,
        });
    }

    /// Starts one Provider sentence; returns the server seq its audio belongs
    /// to.
    pub(super) fn begin(&mut self, index: u32, text: Option<&str>) -> Option<u32> {
        let primary = self.primary_for(text);
        if let Some(open) = &mut self.open {
            if open.index.is_none() || open.index == Some(index) {
                if open.index.is_none() {
                    open.index = Some(index);
                    open.primary = primary.or(open.primary);
                }
                if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
                    open.begin_text = Some(text.to_owned());
                }
            }
            return open.primary;
        }
        let begin_text = text
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned);
        self.open = Some(OpenSentence {
            index: Some(index),
            primary,
            begin_text,
        });
        primary
    }

    /// Chooses the server seq that carries a Provider sentence's audio: when
    /// `text` matches a merged run whose front entries were dropped, attributes
    /// audio to the first non-dropped entry it covers; otherwise falls back to
    /// the front pending entry so audio belonging solely to a dropped sentence
    /// is never misrouted onto the next sentence.
    fn primary_for(&self, text: Option<&str>) -> Option<u32> {
        if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
            let chars = map_chars(text);
            if !chars.is_empty() {
                let (matched, offsets) = self.match_text(&chars);
                if matched
                    && let Some(seq) = offsets.into_iter().find_map(|(idx, _)| {
                        self.pending
                            .get(idx)
                            .filter(|entry| !entry.dropped)
                            .map(|entry| entry.seq)
                    })
                {
                    return Some(seq);
                }
            }
        }
        self.pending.front().map(|entry| entry.seq)
    }

    /// The server seq the current Provider sentence's audio belongs to.
    ///
    /// Audio may arrive with no `sentence-begin`; it is attributed to the
    /// front queued sentence and associated at the Provider sentence end.
    pub(super) fn audio_target(&mut self) -> Option<u32> {
        if let Some(open) = &self.open {
            return open.primary;
        }
        let primary = self.pending.front().map(|entry| entry.seq)?;
        self.open = Some(OpenSentence {
            index: None,
            primary: Some(primary),
            begin_text: None,
        });
        Some(primary)
    }

    /// Ends the current Provider sentence and advances the server sequence
    /// by the Provider text it covered.
    pub(super) fn end(&mut self, index: u32, text: Option<&str>) -> MapEnd {
        let open = self.open.take();
        let begin_text = open.as_ref().and_then(|open| open.begin_text.clone());
        let index_mismatch = open
            .as_ref()
            .and_then(|open| open.index)
            .is_some_and(|begin| begin != index);
        let primary = open
            .as_ref()
            .and_then(|open| open.primary)
            .or_else(|| self.pending.front().map(|entry| entry.seq));
        let provider_text = text
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
            .or(begin_text);
        let Some(provider_text) = provider_text else {
            return self.fallback(primary, true);
        };
        let provider_chars = map_chars(&provider_text);
        if provider_chars.is_empty() || index_mismatch {
            return self.fallback(primary, true);
        }
        if self.pending.is_empty() {
            return MapEnd {
                primary,
                completed: Vec::new(),
                mismatch: true,
            };
        }
        let (matched, offsets) = self.match_text(&provider_chars);
        if !matched {
            return self.fallback(primary, true);
        }
        for (index, offset) in offsets {
            if let Some(entry) = self.pending.get_mut(index) {
                entry.offset = offset;
            }
        }
        let mut completed = Vec::new();
        while let Some(entry) = self.pending.front() {
            if entry.offset < entry.chars.len() {
                break;
            }
            let entry = self.pending.pop_front().expect("the checked front entry");
            completed.push(MapDone {
                seq: entry.seq,
                dropped: entry.dropped,
            });
        }
        MapEnd {
            primary,
            completed,
            mismatch: false,
        }
    }

    /// Marks a server sentence dropped by a restart. Its provider text is
    /// still consumed so the following sentences stay aligned, while its
    /// audio and completion are ignored.
    pub(super) fn drop_seq(&mut self, seq: u32) {
        if let Some(entry) = self.pending.iter_mut().find(|entry| entry.seq == seq) {
            entry.dropped = true;
        }
        let begin_text = self
            .open
            .as_ref()
            .filter(|open| open.primary == Some(seq))
            .and_then(|open| open.begin_text.clone());
        if let Some(text) = begin_text {
            let primary = self.primary_for(Some(&text));
            if let Some(open) = &mut self.open {
                open.primary = primary;
            }
        }
    }

    /// Returns every server sentence still unresolved and clears the map, so
    /// a failed or finished task can release or fall back to them.
    pub(super) fn take_all_pending(&mut self) -> Vec<MapPending> {
        self.open = None;
        self.pending
            .drain(..)
            .map(|entry| MapPending {
                seq: entry.seq,
                text: entry.text,
                dropped: entry.dropped,
            })
            .collect()
    }

    /// Forgets Provider-side state at the end of one task; queued server
    /// sentences are already settled before the next task starts.
    pub(super) fn reset_task(&mut self) {
        self.open = None;
    }

    /// Forgets all provider and server mapping state.
    pub(super) fn reset(&mut self) {
        self.pending.clear();
        self.open = None;
    }

    /// Attempts to consume `provider` from the front of the pending queue
    /// without mutating it; returns the new offsets on success.
    fn match_text(&self, provider: &[char]) -> (bool, Vec<(usize, usize)>) {
        let mut offsets = Vec::new();
        let mut provider_index = 0;
        let mut pending_index = 0;
        while provider_index < provider.len() {
            let Some(entry) = self.pending.get(pending_index) else {
                return (false, Vec::new());
            };
            if entry.offset >= entry.chars.len() {
                pending_index += 1;
                continue;
            }
            let remaining = &entry.chars[entry.offset..];
            let take = remaining.len().min(provider.len() - provider_index);
            if provider[provider_index..provider_index + take] != remaining[..take] {
                return (false, Vec::new());
            }
            offsets.push((pending_index, entry.offset + take));
            provider_index += take;
            if take == remaining.len() {
                pending_index += 1;
            } else {
                break;
            }
        }
        (true, offsets)
    }

    /// Strict-order fallback: one Provider sentence completes the front
    /// server sentence, whatever its text said.
    fn fallback(&mut self, primary: Option<u32>, mismatch: bool) -> MapEnd {
        let completed = self
            .pending
            .pop_front()
            .map(|entry| {
                vec![MapDone {
                    seq: entry.seq,
                    dropped: entry.dropped,
                }]
            })
            .unwrap_or_default();
        MapEnd {
            primary,
            completed,
            mismatch,
        }
    }
}

/// One command the conversation sends to a synthesis turn.
#[derive(Debug)]
enum TurnCommand {
    /// Connect early and start a task while the reply text is still coming.
    Prewarm,
    /// Send one sentence, after admitting its quota.
    Sentence { seq: u32, text: String },
    /// Finish the current task and keep the socket for a later sentence.
    Pause,
    /// Finish all queued sentences, close the socket, and report TurnEnded.
    End,
    /// Forget dropped sentences without speaking them.
    Drop(BTreeSet<u32>),
}

/// The conversation's handle to one synthesis turn.
pub(super) struct TtsTurn {
    commands: mpsc::UnboundedSender<TurnCommand>,
    abort: AbortHandle,
    /// Wakes an in-flight HTTP fallback when its sentence is dropped.
    cancelled: Arc<Notify>,
    cancelled_seqs: Arc<StdMutex<BTreeSet<u32>>>,
    /// The playback epoch this turn belongs to; a newer epoch makes it stale.
    pub(super) epoch: u64,
    /// Whether an End was sent; no new sentence may enter this turn.
    pub(super) ending: bool,
}

impl TtsTurn {
    pub(super) fn prewarm(&self) {
        let _ = self.commands.send(TurnCommand::Prewarm);
    }

    pub(super) fn sentence(&self, seq: u32, text: String) {
        let _ = self.commands.send(TurnCommand::Sentence { seq, text });
    }

    pub(super) fn pause(&self) {
        let _ = self.commands.send(TurnCommand::Pause);
    }

    pub(super) fn end(&mut self) {
        self.ending = true;
        let _ = self.commands.send(TurnCommand::End);
    }

    pub(super) fn drop_seqs(&self, seqs: BTreeSet<u32>) {
        if seqs.is_empty() {
            return;
        }
        if let Ok(mut cancelled) = self.cancelled_seqs.lock() {
            cancelled.extend(seqs.iter().copied());
        }
        self.cancelled.notify_one();
        let _ = self.commands.send(TurnCommand::Drop(seqs));
    }

    pub(super) fn abort(&self) {
        self.abort.abort();
    }
}

impl Drop for TtsTurn {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

/// Everything one synthesis turn needs to own its socket and tasks.
pub(super) struct TtsTurnConfig {
    pub(super) server: Arc<SpaceServer>,
    pub(super) account: Id,
    pub(super) chat: Id,
    pub(super) bot: Id,
    pub(super) bot_name: String,
    pub(super) target: Target,
    pub(super) voice: Option<String>,
    pub(super) negotiated: NegotiatedFormat,
    pub(super) allow_mp3: bool,
    pub(super) epoch: u64,
    pub(super) epoch_rx: watch::Receiver<u64>,
    pub(super) audio: mpsc::Sender<AudioEvent>,
}

/// Starts one self-contained CosyVoice synthesis turn.
pub(super) fn spawn_tts_turn(config: TtsTurnConfig) -> TtsTurn {
    let (commands, receiver) = mpsc::unbounded_channel();
    let epoch = config.epoch;
    let cancelled = Arc::new(Notify::new());
    let cancelled_seqs = Arc::new(StdMutex::new(BTreeSet::new()));
    let turn_cancelled = Arc::clone(&cancelled);
    let turn_cancelled_seqs = Arc::clone(&cancelled_seqs);
    let task = tokio::spawn(async move {
        Turn::new(config, receiver, turn_cancelled, turn_cancelled_seqs)
            .run()
            .await;
    });
    TtsTurn {
        commands,
        abort: task.abort_handle(),
        cancelled,
        cancelled_seqs,
        epoch,
        ending: false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskState {
    /// The socket is open with no active task; the next text starts one.
    Idle,
    /// A task is active and accepts text.
    Active,
    /// finish-task was sent; text waits for the task's Finished event.
    Finishing,
}

enum ConnectFailure {
    Epoch,
    Model(ModelError),
}

#[derive(Debug)]
struct Input {
    seq: u32,
    text: String,
}

struct Turn {
    server: Arc<SpaceServer>,
    account: Id,
    chat: Id,
    bot: Id,
    bot_name: String,
    target: Target,
    voice: Option<String>,
    negotiated: NegotiatedFormat,
    allow_mp3: bool,
    cancelled: Arc<Notify>,
    cancelled_seqs: Arc<StdMutex<BTreeSet<u32>>>,
    epoch: u64,
    epoch_rx: watch::Receiver<u64>,
    audio: mpsc::Sender<AudioEvent>,
    commands: mpsc::UnboundedReceiver<TurnCommand>,
    session: Option<CosyVoiceSession>,
    session_events: Option<mpsc::Receiver<TtsEvent>>,
    state: TaskState,
    prewarm_wanted: bool,
    pause_wanted: bool,
    end_wanted: bool,
    fallback: bool,
    inputs: VecDeque<Input>,
    fallback_jobs: VecDeque<Input>,
    billings: HashMap<u32, Billing>,
    outstanding: BTreeSet<u32>,
    map: SentenceMap,
    stop: bool,
}

impl Turn {
    fn new(
        config: TtsTurnConfig,
        commands: mpsc::UnboundedReceiver<TurnCommand>,
        cancelled: Arc<Notify>,
        cancelled_seqs: Arc<StdMutex<BTreeSet<u32>>>,
    ) -> Self {
        Self {
            server: config.server,
            account: config.account,
            chat: config.chat,
            bot: config.bot,
            bot_name: config.bot_name,
            target: config.target,
            voice: config.voice,
            negotiated: config.negotiated,
            allow_mp3: config.allow_mp3,
            cancelled,
            cancelled_seqs,
            epoch: config.epoch,
            epoch_rx: config.epoch_rx,
            audio: config.audio,
            commands,
            session: None,
            session_events: None,
            state: TaskState::Idle,
            prewarm_wanted: false,
            pause_wanted: false,
            end_wanted: false,
            fallback: false,
            inputs: VecDeque::new(),
            fallback_jobs: VecDeque::new(),
            billings: HashMap::new(),
            outstanding: BTreeSet::new(),
            map: SentenceMap::new(),
            stop: false,
        }
    }

    fn epoch_current(&self) -> bool {
        *self.epoch_rx.borrow() == self.epoch
    }

    async fn run(mut self) {
        loop {
            if !self.epoch_current() || self.stop {
                return;
            }
            if self.drive().await {
                return;
            }
            if self.stop {
                return;
            }
            tokio::select! {
                biased;
                command = self.commands.recv() => match command {
                    Some(command) => self.on_command(command).await,
                    None => return,
                },
                event = next_turn_event(&mut self.session_events) => match event {
                    Some(event) => self.on_event(event).await,
                    None => {
                        self.session_events = None;
                        self.on_session_failure(None).await;
                    }
                },
                _ = self.epoch_rx.changed() => return,
            }
        }
    }

    /// Applies every state change that is ready without waiting for the
    /// Provider. Returns true when the turn closed and sent TurnEnded.
    async fn drive(&mut self) -> bool {
        loop {
            if !self.epoch_current() {
                return true;
            }
            if self.fallback {
                while let Some(job) = self.fallback_jobs.pop_front() {
                    self.synthesize_http(job).await;
                    if self.stop {
                        return false;
                    }
                }
                while let Some(input) = self.inputs.pop_front() {
                    self.synthesize_http(input).await;
                    if self.stop {
                        return false;
                    }
                }
                if self.end_wanted {
                    self.end_wanted = false;
                    self.pause_wanted = false;
                    self.finish_turn().await;
                    return true;
                }
                self.pause_wanted = false;
                return false;
            }
            if self.session.is_none() {
                if self.prewarm_wanted {
                    self.prewarm_wanted = false;
                    match self.connect().await {
                        Ok(()) => continue,
                        Err(ConnectFailure::Epoch) => return true,
                        Err(ConnectFailure::Model(error)) => {
                            tracing::info!(
                                target: "neha::voice",
                                event = "voice.session.tts_prewarm_failed",
                                error_kind = error.transport_kind().unwrap_or("upstream"),
                                chat_id = %self.chat,
                                "a CosyVoice prewarm did not connect; the first sentence retries"
                            );
                            return false;
                        }
                    }
                }
                if self.inputs.is_empty() {
                    if self.end_wanted {
                        self.end_wanted = false;
                        self.pause_wanted = false;
                        self.finish_turn().await;
                        return true;
                    }
                    self.pause_wanted = false;
                    return false;
                }
                match self.connect().await {
                    Ok(()) => continue,
                    Err(ConnectFailure::Epoch) => return true,
                    Err(ConnectFailure::Model(error)) => {
                        tracing::info!(
                            target: "neha::voice",
                            event = "voice.session.tts_fallback",
                            error_kind = error.transport_kind().unwrap_or("upstream"),
                            chat_id = %self.chat,
                            "a CosyVoice session did not open; the speech endpoint serves"
                        );
                        self.fallback = true;
                        continue;
                    }
                }
            }
            if self.state == TaskState::Finishing {
                return false;
            }
            while let Some(input) = self.inputs.pop_front() {
                self.send_cosy(input).await;
                if self.stop {
                    return false;
                }
                if self.fallback {
                    break;
                }
            }
            if self.fallback {
                continue;
            }
            if self.end_wanted {
                if self.state == TaskState::Active {
                    if let Some(session) = &self.session {
                        session.finish();
                    }
                    self.state = TaskState::Finishing;
                    return false;
                }
                self.end_wanted = false;
                self.pause_wanted = false;
                self.finish_turn().await;
                return true;
            }
            if self.pause_wanted {
                if self.state == TaskState::Active {
                    if let Some(session) = &self.session {
                        session.finish();
                    }
                    self.state = TaskState::Finishing;
                }
                self.pause_wanted = false;
                return false;
            }
            return false;
        }
    }

    async fn on_command(&mut self, command: TurnCommand) {
        match command {
            TurnCommand::Prewarm => {
                if self.session.is_none() && !self.fallback {
                    self.prewarm_wanted = true;
                }
            }
            TurnCommand::Sentence { seq, text } => {
                self.outstanding.insert(seq);
                self.inputs.push_back(Input { seq, text });
            }
            TurnCommand::Pause => {
                self.pause_wanted = true;
            }
            TurnCommand::End => {
                self.end_wanted = true;
            }
            TurnCommand::Drop(seqs) => {
                for seq in seqs {
                    self.inputs.retain(|input| input.seq != seq);
                    self.fallback_jobs.retain(|job| job.seq != seq);
                    self.billings.remove(&seq);
                    self.map.drop_seq(seq);
                    if self.outstanding.remove(&seq) {
                        self.emit_done(seq, Err(TtsFailure::Superseded)).await;
                    }
                }
            }
        }
    }

    async fn connect(&mut self) -> Result<(), ConnectFailure> {
        let provider = self.target.provider_id.to_string();
        let request = CosyVoiceRequest {
            base_url: &self.target.base_url,
            api_key: &self.target.api_key,
            model: &self.target.model_name,
            provider: &provider,
            provider_scope: self.target.scope,
            protocol: self.target.protocol,
            voice: self.voice.as_deref(),
            sample_rate: PLAYBACK_SAMPLE_RATE,
        };
        let mut epoch_rx = self.epoch_rx.clone();
        let connected = tokio::select! {
            _ = epoch_rx.changed() => return Err(ConnectFailure::Epoch),
            connected = self.server.model.connect_cosyvoice_tts(request) => connected,
        };
        if !self.epoch_current() {
            return Err(ConnectFailure::Epoch);
        }
        let mut session = connected.map_err(ConnectFailure::Model)?;
        let events = std::mem::replace(session.events(), mpsc::channel::<TtsEvent>(1).1);
        self.session = Some(session);
        self.session_events = Some(events);
        self.state = TaskState::Active;
        Ok(())
    }

    async fn admit(&mut self, seq: u32, text: &str) -> Option<Billing> {
        let chars = u64::try_from(text.chars().count()).unwrap_or(u64::MAX);
        let meter = usage_meter(
            &self.server,
            self.account,
            &self.target,
            SpeechRole::Synthesize,
        )
        .with_bot(self.bot, self.bot_name.clone());
        let mut epoch_rx = self.epoch_rx.clone();
        let admitted = tokio::select! {
            _ = epoch_rx.changed() => {
                self.stop = true;
                return None;
            }
            admitted = meter.begin_attempt(CallEstimate {
                tts_characters: chars,
                ..CallEstimate::default()
            }) => admitted,
        };
        match admitted {
            Ok(reservation) => {
                if !self.epoch_current() {
                    self.stop = true;
                    return None;
                }
                Some(Billing {
                    meter,
                    reservation,
                    recorded: false,
                    chars,
                })
            }
            Err(detail) => {
                self.emit_done(seq, Err(TtsFailure::Quota(detail))).await;
                None
            }
        }
    }

    async fn send_cosy(&mut self, input: Input) {
        let Some(billing) = self.admit(input.seq, &input.text).await else {
            return;
        };
        let sent = self
            .session
            .as_ref()
            .is_some_and(|session| session.send_text(&input.text));
        if !sent {
            self.on_session_failure(None).await;
            self.billings.insert(input.seq, billing);
            self.fallback_jobs.push_back(input);
            return;
        }
        self.billings.insert(input.seq, billing);
        self.map.push(input.seq, input.text);
        if self.state == TaskState::Idle {
            self.state = TaskState::Active;
        }
    }

    async fn synthesize_http(&mut self, input: Input) {
        if self.is_cancelled(input.seq) {
            self.billings.remove(&input.seq);
            self.emit_done(input.seq, Err(TtsFailure::Superseded)).await;
            return;
        }
        let mut billing = match self.billings.remove(&input.seq) {
            Some(billing) => billing,
            None => {
                let Some(billing) = self.admit(input.seq, &input.text).await else {
                    return;
                };
                billing
            }
        };
        if !self.epoch_current() {
            self.stop = true;
            return;
        }
        let synthesis = Synthesis {
            server: Arc::clone(&self.server),
            account: self.account,
            bot: self.bot,
            bot_name: self.bot_name.clone(),
            target: self.target.clone(),
            wire: TtsWire::Http,
            voice: self.voice.clone(),
            negotiated: self.negotiated.clone(),
            allow_mp3: self.allow_mp3,
            text: input.text,
            seq: input.seq,
            epoch: self.epoch,
            epoch_rx: self.epoch_rx.clone(),
            audio: self.audio.clone(),
        };
        let mut epoch_rx = self.epoch_rx.clone();
        let cancelled = Arc::clone(&self.cancelled);
        let cancelled_seqs = Arc::clone(&self.cancelled_seqs);
        let result = tokio::select! {
            result = speak_http(&synthesis, &mut billing, &mut epoch_rx) => result,
            () = wait_until_cancelled(&cancelled, &cancelled_seqs, input.seq) => {
                Err(TtsFailure::Superseded)
            }
        };
        drop(billing);
        if !self.epoch_current() {
            self.stop = true;
            return;
        }
        match result {
            Ok(()) => self.emit_done(input.seq, Ok(())).await,
            Err(TtsFailure::Superseded) => {
                if self.epoch_current() {
                    self.emit_done(input.seq, Err(TtsFailure::Superseded)).await;
                } else {
                    self.stop = true;
                }
            }
            Err(failure) => self.emit_done(input.seq, Err(failure)).await,
        }
    }

    fn is_cancelled(&self, seq: u32) -> bool {
        self.cancelled_seqs
            .lock()
            .map(|cancelled| cancelled.contains(&seq))
            .unwrap_or(false)
    }

    async fn send_audio(&mut self, event: AudioEvent) -> bool {
        let mut epoch_rx = self.epoch_rx.clone();
        if *epoch_rx.borrow() != self.epoch {
            return false;
        }
        let audio = self.audio.clone();
        tokio::select! {
            _ = epoch_rx.changed() => false,
            sent = audio.send(event) => sent.is_ok(),
        }
    }

    async fn emit_done(&mut self, seq: u32, result: Result<(), TtsFailure>) {
        self.outstanding.remove(&seq);
        if !self
            .send_audio(AudioEvent::Done {
                epoch: self.epoch,
                seq,
                result,
            })
            .await
        {
            self.stop = true;
        }
    }

    async fn on_event(&mut self, event: TtsEvent) {
        if !self.epoch_current() {
            self.stop = true;
            return;
        }
        match event {
            TtsEvent::Audio(bytes) => self.on_audio(bytes).await,
            TtsEvent::SentenceStarted { index, text } => {
                if self.map.begin(index, Some(&text)).is_none() {
                    tracing::debug!(
                        target: "neha::voice",
                        event = "voice.session.tts_map_mismatch",
                        chat_id = %self.chat,
                        "a Provider sentence started with no server sentence queued"
                    );
                }
            }
            TtsEvent::SentenceEnded { index, text, .. } => {
                let end = self.map.end(index, Some(&text));
                if end.mismatch {
                    tracing::debug!(
                        target: "neha::voice",
                        event = "voice.session.tts_map_mismatch",
                        chat_id = %self.chat,
                        primary = ?end.primary,
                        "a Provider sentence did not match the queued text; strict order served"
                    );
                }
                for done in end.completed {
                    if done.dropped {
                        self.billings.remove(&done.seq);
                        continue;
                    }
                    if let Some(billing) = self.billings.get_mut(&done.seq)
                        && !billing.recorded
                    {
                        billing.record().await;
                        if !self.epoch_current() {
                            self.stop = true;
                            return;
                        }
                    }
                    self.billings.remove(&done.seq);
                    self.emit_done(done.seq, Ok(())).await;
                }
            }
            TtsEvent::Finished => self.on_finished().await,
            TtsEvent::Error(error) => self.on_session_failure(Some(error)).await,
            TtsEvent::Closed => self.on_session_failure(None).await,
        }
    }

    async fn on_audio(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let Some(seq) = self.map.audio_target() else {
            tracing::debug!(
                target: "neha::voice",
                event = "voice.session.tts_map_mismatch",
                chat_id = %self.chat,
                "audio arrived with no server sentence to carry it"
            );
            return;
        };
        let Some(needs_record) = self.billings.get(&seq).map(|billing| !billing.recorded) else {
            return;
        };
        if needs_record {
            if let Some(billing) = self.billings.get_mut(&seq) {
                billing.record().await;
            }
            if !self.epoch_current() {
                self.stop = true;
                return;
            }
        }
        if !self
            .send_audio(AudioEvent::Chunk {
                epoch: self.epoch,
                seq,
                bytes,
                format: SpeechAudioFormat::Pcm,
            })
            .await
        {
            self.stop = true;
        }
    }

    async fn on_finished(&mut self) {
        let leftovers = self.map.take_all_pending();
        if !leftovers.is_empty() {
            tracing::debug!(
                target: "neha::voice",
                event = "voice.session.tts_map_mismatch",
                chat_id = %self.chat,
                pending = leftovers.len(),
                "a task finished with Provider sentences unmapped; strict order served"
            );
        }
        for entry in leftovers {
            // A leftover sentence never reached a Provider sentence boundary.
            // If it produced audio, the first audio chunk already recorded
            // its billing; a leftover with no audio produced nothing to bill,
            // so it is released without recording a row.
            self.billings.remove(&entry.seq);
            if !entry.dropped {
                self.emit_done(entry.seq, Ok(())).await;
            }
        }
        self.map.reset_task();
        self.state = TaskState::Idle;
    }

    async fn on_session_failure(&mut self, error: Option<ModelError>) {
        self.session = None;
        self.session_events = None;
        self.state = TaskState::Idle;
        let pending = self.map.take_all_pending();
        self.map.reset_task();
        let error_kind = error.as_ref().map_or("closed", |error| {
            error.transport_kind().unwrap_or("upstream")
        });
        tracing::info!(
            target: "neha::voice",
            event = "voice.session.tts_fallback",
            error_kind,
            chat_id = %self.chat,
            "a CosyVoice session failed; the speech endpoint serves the remaining sentences"
        );
        let mut failure = error.map(TtsFailure::Upstream);
        for entry in pending {
            if entry.dropped {
                self.billings.remove(&entry.seq);
                continue;
            }
            let recorded = self
                .billings
                .get(&entry.seq)
                .is_some_and(|billing| billing.recorded);
            if recorded {
                self.billings.remove(&entry.seq);
                let result = Err(failure.take().unwrap_or(TtsFailure::Stream));
                self.emit_done(entry.seq, result).await;
            } else if self.billings.contains_key(&entry.seq) {
                self.fallback_jobs.push_back(Input {
                    seq: entry.seq,
                    text: entry.text,
                });
            } else {
                self.inputs.push_back(Input {
                    seq: entry.seq,
                    text: entry.text,
                });
            }
        }
        self.fallback = true;
        self.pause_wanted = false;
        self.prewarm_wanted = false;
    }

    async fn finish_turn(&mut self) {
        self.session = None;
        self.session_events = None;
        self.state = TaskState::Idle;
        let lingering: Vec<u32> = self.outstanding.iter().copied().collect();
        for seq in lingering {
            self.billings.remove(&seq);
            self.emit_done(seq, Ok(())).await;
        }
        self.billings.clear();
        self.inputs.clear();
        self.fallback_jobs.clear();
        self.map.reset();
        self.pause_wanted = false;
        self.end_wanted = false;
        if !self
            .send_audio(AudioEvent::TurnEnded { epoch: self.epoch })
            .await
        {
            self.stop = true;
        }
    }
}

async fn next_turn_event(events: &mut Option<mpsc::Receiver<TtsEvent>>) -> Option<TtsEvent> {
    match events.as_mut() {
        Some(events) => events.recv().await,
        None => std::future::pending::<Option<TtsEvent>>().await,
    }
}

/// Resolves once `seq` was dropped from the conversation while this turn was
/// serving an HTTP fallback.
async fn wait_until_cancelled(
    cancelled: &Arc<Notify>,
    cancelled_seqs: &Arc<StdMutex<BTreeSet<u32>>>,
    seq: u32,
) {
    loop {
        if cancelled_seqs
            .lock()
            .map(|set| set.contains(&seq))
            .unwrap_or(false)
        {
            return;
        }
        cancelled.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::SentenceMap;

    fn completed(end: &super::MapEnd) -> Vec<(u32, bool)> {
        end.completed
            .iter()
            .map(|done| (done.seq, done.dropped))
            .collect()
    }

    #[test]
    fn a_provider_sentence_split_across_server_sentences_keeps_the_primary_until_covered() {
        let mut map = SentenceMap::new();
        map.push(
            1,
            "This is a long sentence that the provider splits.".to_owned(),
        );
        assert_eq!(map.audio_target(), Some(1));
        let end = map.end(0, Some("This is a long sentence"));
        assert!(!end.mismatch);
        assert!(
            end.completed.is_empty(),
            "the server sentence is still open"
        );

        assert_eq!(map.audio_target(), Some(1));
        let end = map.end(1, Some("that the provider splits."));
        assert!(!end.mismatch);
        assert_eq!(completed(&end), vec![(1, false)]);
    }

    #[test]
    fn a_provider_sentence_merging_server_sentences_completes_them_in_order() {
        let mut map = SentenceMap::new();
        map.push(1, "First one.".to_owned());
        map.push(2, "Second one.".to_owned());
        assert_eq!(map.audio_target(), Some(1));
        let end = map.end(0, Some("First one. Second one."));
        assert!(!end.mismatch);
        assert_eq!(completed(&end), vec![(1, false), (2, false)]);
    }

    #[test]
    fn mismatched_or_missing_text_falls_back_to_strict_order() {
        let mut map = SentenceMap::new();
        map.push(1, "Hello there.".to_owned());
        map.push(2, "General Kenobi.".to_owned());
        assert_eq!(map.audio_target(), Some(1));
        let end = map.end(0, Some("something else entirely"));
        assert!(end.mismatch);
        assert_eq!(completed(&end), vec![(1, false)]);

        assert_eq!(map.audio_target(), Some(2));
        let end = map.end(1, None);
        assert!(end.mismatch);
        assert_eq!(completed(&end), vec![(2, false)]);
    }

    #[test]
    fn missing_begin_attributes_audio_to_the_front_sentence() {
        let mut map = SentenceMap::new();
        map.push(1, "No begin here.".to_owned());
        assert_eq!(map.audio_target(), Some(1));
        let end = map.end(0, Some("No begin here."));
        assert!(!end.mismatch);
        assert_eq!(completed(&end), vec![(1, false)]);
    }

    #[test]
    fn zero_audio_still_completes_the_mapped_sentence() {
        let mut map = SentenceMap::new();
        map.push(1, "Silent sentence.".to_owned());
        let _ = map.begin(0, Some("Silent sentence."));
        let end = map.end(0, Some("Silent sentence."));
        assert!(!end.mismatch);
        assert_eq!(completed(&end), vec![(1, false)]);
    }

    #[test]
    fn dropped_sentences_still_consume_their_text_without_completion() {
        let mut map = SentenceMap::new();
        map.push(1, "Dropped. ".to_owned());
        map.push(2, "Kept one.".to_owned());
        map.drop_seq(1);
        let end = map.end(0, Some("Dropped. Kept one."));
        assert!(!end.mismatch);
        assert_eq!(completed(&end), vec![(1, true), (2, false)]);
    }

    #[test]
    fn merged_begin_with_dropped_front_attributes_audio_to_the_first_kept_sentence() {
        let mut map = SentenceMap::new();
        map.push(1, "Dropped.".to_owned());
        map.push(2, "Kept one.".to_owned());
        map.drop_seq(1);
        assert_eq!(map.begin(0, Some("Dropped. Kept one.")), Some(2));
        assert_eq!(map.audio_target(), Some(2));

        // Dropping the front after `begin` also re-targets the open sentence.
        let mut map = SentenceMap::new();
        map.push(1, "Dropped.".to_owned());
        map.push(2, "Kept one.".to_owned());
        assert_eq!(map.begin(0, Some("Dropped. Kept one.")), Some(1));
        map.drop_seq(1);
        assert_eq!(map.audio_target(), Some(2));

        // Audio belonging solely to a dropped sentence must never misroute to seq 2.
        let mut map = SentenceMap::new();
        map.push(1, "Dropped.".to_owned());
        map.push(2, "Kept one.".to_owned());
        map.drop_seq(1);
        assert_eq!(map.begin(0, Some("Dropped.")), Some(1));
        assert_eq!(map.audio_target(), Some(1));
    }

    #[tokio::test]
    async fn merged_and_finished_sentences_bill_audio_and_not_empty_leftovers() {
        use std::sync::Arc;

        use neha::id::Id;
        use neha::model::SpeechApi;
        use neha::surface::ProviderProtocol;
        use neha::usage::{ModelPricing, ProviderScope, UsageCallKind};
        use tokio::sync::{mpsc, watch};

        use crate::server::SpaceServer;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let server = Arc::new(SpaceServer::open(home).await.unwrap());
        let account = Id::new();
        let (epoch_tx, epoch_rx) = watch::channel(1_u64);
        let (audio_tx, mut audio_rx) = mpsc::channel(16);
        let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let mut turn = super::Turn::new(
            super::TtsTurnConfig {
                server: Arc::clone(&server),
                account,
                chat: Id::new(),
                bot: Id::new(),
                bot_name: "Bot".to_owned(),
                target: super::Target {
                    base_url: "http://127.0.0.1:9/v1".to_owned(),
                    api_key: String::new(),
                    model_name: "cosyvoice-v2".to_owned(),
                    provider_id: Id::new(),
                    provider_label: "DashScope".to_owned(),
                    model_id: Id::new(),
                    scope: ProviderScope::Space,
                    protocol: ProviderProtocol::ChatCompletions,
                    tts_api: SpeechApi::OpenAi,
                    pricing: Some(ModelPricing {
                        tts_per_million_chars: Some(1_000_000),
                        ..ModelPricing::free()
                    }),
                    realtime_kind: None,
                },
                voice: None,
                negotiated: super::NegotiatedFormat::new(),
                allow_mp3: false,
                epoch: 1,
                epoch_rx,
                audio: audio_tx,
            },
            cmd_rx,
            Arc::new(super::Notify::new()),
            Arc::new(super::StdMutex::new(super::BTreeSet::new())),
        );

        // Two sentences merged into one Provider sentence: audio arrives under
        // seq 1, and SentenceEnded must also bill seq 2 before completing it.
        for (seq, text) in [(1, "First one."), (2, "Second one.")] {
            let billing = turn.admit(seq, text).await.expect("admitted");
            turn.billings.insert(seq, billing);
            turn.map.push(seq, text.to_owned());
        }
        turn.on_event(super::TtsEvent::SentenceStarted {
            index: 0,
            text: "First one. Second one.".to_owned(),
        })
        .await;
        turn.on_event(super::TtsEvent::Audio(vec![1, 2, 3, 4]))
            .await;
        turn.on_event(super::TtsEvent::SentenceEnded {
            index: 0,
            text: "First one. Second one.".to_owned(),
            characters: None,
        })
        .await;

        // Task finish with an unmapped sentence and a dropped one: neither
        // produced audio, so neither is billed.
        for (seq, text) in [(3, "Leftover."), (4, "Dropped leftover.")] {
            let billing = turn.admit(seq, text).await.expect("admitted");
            turn.billings.insert(seq, billing);
            turn.map.push(seq, text.to_owned());
        }
        turn.map.drop_seq(4);
        turn.on_event(super::TtsEvent::Finished).await;

        let rows = server
            .store
            .usage()
            .usage_records(Some(account), None, false)
            .await
            .unwrap();
        let speech_costs: Vec<u64> = rows
            .into_iter()
            .filter(|row| row.call_kind == UsageCallKind::Speech)
            .map(|row| row.cost_micro_usd)
            .collect();
        assert_eq!(speech_costs, vec![10, 11]);

        drop(epoch_tx);
        while audio_rx.try_recv().is_ok() {}
        server.close();
    }

    #[test]
    fn a_new_task_resets_provider_side_state() {
        let mut map = SentenceMap::new();
        map.push(1, "First task.".to_owned());
        let end = map.end(0, Some("First task."));
        assert_eq!(completed(&end), vec![(1, false)]);
        map.reset_task();
        map.push(2, "Second task.".to_owned());
        let end = map.end(0, Some("Second task."));
        assert!(!end.mismatch);
        assert_eq!(completed(&end), vec![(2, false)]);
    }
}
