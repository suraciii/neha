//! The conversation's bookkeeping: what the loop reads from its tasks,
//! the listener's utterance, the followed Runs and their screen waits,
//! and the sentences queued for speech.

use super::*;

use neha::record::QuestionAnswer;

/// The share of the heard bigrams a spoken sentence must cover to count as
/// its echo. A paraphrase or a fresh answer stays below it.
const ECHO_RATIO: f64 = 0.6;

/// A spoken sentence is a possible echo for this long after it was announced.
const ECHO_WINDOW: Duration = Duration::from_secs(10);

/// How many recently spoken sentences are remembered; older lines cannot
/// still be echoing through the room.
const ECHO_MAX_SENTENCES: usize = 3;

/// The heard text may be a little longer than the sentence (a filler word, a
/// repeated tail) and still be its echo, but a real follow-up question is
/// much longer than the line it answers.
const ECHO_LENGTH_FACTOR: f64 = 1.2;

/// One spoken sentence remembered for echo comparison.
struct SpokenSentence {
    text: String,
    at: Instant,
}

/// Guards the listener's transcripts against the Bot's own speech.
///
/// A microphone without acoustic echo cancellation still hears the Bot; the
/// transcript that comes back then reads like what the Bot just said. The
/// guard compares the heard text against the sentences announced most
/// recently and drops the ones that are clearly a playback echo. When the
/// client reports an active echo-cancellation reference the guard trusts it
/// and filters nothing, so a listener may repeat the Bot's words.
pub(super) struct EchoGuard {
    sentences: Vec<SpokenSentence>,
    aec_active: bool,
}

impl EchoGuard {
    pub(super) fn new() -> Self {
        Self {
            sentences: Vec::new(),
            aec_active: false,
        }
    }

    /// Records whether the client has an active echo-cancellation reference.
    pub(super) fn set_aec_active(&mut self, active: bool) {
        self.aec_active = active;
    }

    /// Whether the client reports an active echo-cancellation reference.
    pub(super) fn aec_active(&self) -> bool {
        self.aec_active
    }

    /// Remembers a sentence the Bot is about to speak, at `at`.
    pub(super) fn remember(&mut self, text: &str, at: Instant) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.sentences.retain(|sentence| {
            at.saturating_duration_since(sentence.at) <= ECHO_WINDOW && sentence.text != trimmed
        });
        self.sentences.push(SpokenSentence {
            text: trimmed.to_owned(),
            at,
        });
        if self.sentences.len() > ECHO_MAX_SENTENCES {
            let excess = self.sentences.len() - ECHO_MAX_SENTENCES;
            self.sentences.drain(..excess);
        }
    }

    /// Whether the heard text echoes one of the recently spoken sentences.
    ///
    /// Each sentence is compared on its own: joining them would let two
    /// unrelated lines overlap enough to swallow a new, short request.
    pub(super) fn is_echo(&self, heard: &str, at: Instant) -> bool {
        if self.aec_active {
            return false;
        }
        self.sentences.iter().any(|sentence| {
            at.saturating_duration_since(sentence.at) <= ECHO_WINDOW
                && is_playback_echo(&sentence.text, heard)
        })
    }
}

/// Letters and digits only, in every script: case, spacing, and punctuation
/// do not survive a trip through speech recognition, so they do not take
/// part in the comparison.
fn normalize_echo_text(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|character| character.is_alphanumeric())
        .collect()
}

/// Character bigrams, with a single character kept as its own gram.
fn char_bigrams(text: &str) -> Vec<String> {
    let characters: Vec<char> = text.chars().collect();
    match characters.len() {
        0 => Vec::new(),
        1 => vec![characters[0].to_string()],
        _ => characters
            .windows(2)
            .map(|pair| pair.iter().collect())
            .collect(),
    }
}

/// How much of what was heard is contained in the spoken sentence, 0..1.
///
/// The heard text is the numerator: a short partial of a playing sentence is
/// a full match, while a new sentence that happens to quote a few words is
/// not.
fn playback_echo_ratio(source: &str, incoming: &str) -> f64 {
    if source.is_empty() || incoming.is_empty() {
        return 0.0;
    }
    let known: BTreeSet<String> = char_bigrams(source).into_iter().collect();
    let heard = char_bigrams(incoming);
    if heard.is_empty() {
        return 0.0;
    }
    let matched = heard.iter().filter(|gram| known.contains(*gram)).count();
    matched as f64 / heard.len() as f64
}

/// One heard string against one spoken sentence, with both guards: enough
/// shared bigrams and a length that still fits a partial repeat.
fn is_playback_echo(played: &str, heard: &str) -> bool {
    let source = normalize_echo_text(played);
    let incoming = normalize_echo_text(heard);
    if source.is_empty() || incoming.is_empty() {
        return false;
    }
    if incoming.chars().count() as f64 > source.chars().count() as f64 * ECHO_LENGTH_FACTOR {
        return false;
    }
    playback_echo_ratio(&source, &incoming) >= ECHO_RATIO
}

/// What the loop reads from the tasks it started.
pub(super) enum LoopEvent {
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
pub(super) enum ReplyEvent {
    /// One non-empty text delta.
    Delta(Id, String),
    /// The Provider attempt restarted; the text it streamed so far is void.
    Restart(Id),
}

/// What one synthesizing task reports about its sentence.
pub(super) enum AudioEvent {
    /// Audio bytes of a sentence, in the order the Provider sent them.
    Chunk {
        epoch: u64,
        seq: u32,
        bytes: Vec<u8>,
        format: SpeechAudioFormat,
    },
    /// The sentence's synthesis ended.
    Done {
        epoch: u64,
        seq: u32,
        result: Result<(), TtsFailure>,
    },
    /// Every sentence of one CosyVoice turn ended and its socket closed.
    TurnEnded { epoch: u64 },
}

/// One thing the listener said, as it arrives.
pub(super) struct Utterance {
    /// Whether the socket records; audio counts between `start` and `stop`.
    pub(super) recording: bool,
    pub(super) pcm: Vec<u8>,
    /// The realtime session's final text, when it gave one.
    pub(super) final_text: Option<String>,
    /// The realtime session's measured audio length, when it reported one.
    pub(super) final_ms: Option<u64>,
    /// The quota held while the audio is transcribed.
    pub(super) reservation: Option<ReservationGuard>,
}

impl Utterance {
    pub(super) fn new() -> Self {
        Self {
            recording: false,
            pcm: Vec::new(),
            final_text: None,
            final_ms: None,
            reservation: None,
        }
    }

    /// The audio length so far, in milliseconds.
    pub(super) fn milliseconds(&self) -> u64 {
        (self.pcm.len() / PCM16_BYTES_PER_MS) as u64
    }

    /// Forgets the audio and its reservation.
    pub(super) fn reset(&mut self) {
        self.recording = false;
        self.pcm = Vec::new();
        self.final_text = None;
        self.final_ms = None;
        self.reservation = None;
    }
}

/// What a followed Run is doing.
pub(super) struct RunTrack {
    /// Its actions in flight.
    pub(super) actions: u32,
    /// A quiet Watcher check: no speech, no working state, and a stop_work
    /// must not stop it.
    pub(super) quiet: bool,
    /// Whether this Run may be the conversation's one spoken lane.
    pub(super) eligible: bool,
    /// Completed text of an eligible Run that is not the current speaker; it
    /// is replayed through the splitter when its turn to speak comes.
    pub(super) deferred_text: String,
}

impl RunTrack {
    pub(super) fn new(quiet: bool, eligible: bool) -> Self {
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
pub(super) fn speak_eligible(quiet: bool, subagent: Option<Id>, origin: RunOrigin) -> bool {
    !quiet
        && subagent.is_none()
        && !matches!(
            origin,
            RunOrigin::Subagent | RunOrigin::SubagentDelivery | RunOrigin::ProcessEvent
        )
}

/// A wait the Bot asked the User for.
pub(super) enum Waiting {
    /// An Approval waits on screen; voice never answers it.
    Approval { run: Id },
    /// A Question the listener may answer by voice.
    Question {
        run: Id,
        question: Id,
        options: Vec<String>,
        multi: bool,
    },
    /// A Vault request waits on screen; voice never answers it.
    Credential { run: Id },
    /// A control request waits on screen; voice never answers it.
    ControlRequest { run: Id },
}

impl Waiting {
    /// The kind the `waiting` frame names.
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Self::Approval { .. } => "approval",
            Self::Question { .. } => "question",
            Self::Credential { .. } => "credential",
            Self::ControlRequest { .. } => "control_request",
        }
    }
}

/// One screen wait, with the sentence the listener hears about it.
pub(super) struct WaitEntry {
    pub(super) waiting: Waiting,
    pub(super) summary: String,
}

impl WaitEntry {
    /// The waiting frame the client renders for this wait.
    pub(super) fn frame(&self) -> VoiceServerFrame {
        VoiceServerFrame::Waiting {
            kind: self.waiting.kind().to_owned(),
            summary: self.summary.clone(),
        }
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
pub(super) struct WaitSet {
    pub(super) entries: BTreeMap<Id, WaitEntry>,
}

impl WaitSet {
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Registers one Run's wait, replacing any older wait for that same Run.
    pub(super) fn insert(&mut self, waiting: Waiting, summary: String) {
        self.entries
            .insert(waiting_run(&waiting), WaitEntry { waiting, summary });
    }

    /// Removes only the wait belonging to `run`.
    pub(super) fn resolve(&mut self, run: Id) -> Option<WaitEntry> {
        self.entries.remove(&run)
    }

    /// The wait whose frame the client should show now, if any.
    pub(super) fn latest(&self) -> Option<&WaitEntry> {
        self.entries.values().next_back()
    }

    /// Removes and returns the only wait when it is a Question the listener
    /// may answer; any other composition stays on screen and returns `None`.
    pub(super) fn take_only_question(&mut self) -> Option<WaitEntry> {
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
pub(super) fn waiting_run(waiting: &Waiting) -> Id {
    match waiting {
        Waiting::Approval { run }
        | Waiting::Question { run, .. }
        | Waiting::Credential { run }
        | Waiting::ControlRequest { run } => *run,
    }
}

/// One sentence queued for speech.
pub(super) struct Pending {
    pub(super) text: String,
    /// The Run whose reply this sentence speaks; a Provider restart drops
    /// only that Run's unsent sentences.
    pub(super) owner: Id,
    /// The audio container of this sentence's chunks.
    pub(super) format: SpeechAudioFormat,
    /// Whether a task started synthesizing it.
    pub(super) started: bool,
    /// Audio the task sent before the sentence's turn came.
    pub(super) chunks: VecDeque<Vec<u8>>,
    /// Whether the task reported the end of the synthesis.
    pub(super) done: bool,
    pub(super) failed: Option<TtsFailure>,
}

/// The sentence being sent.
pub(super) struct Head {
    pub(super) seq: u32,
    pub(super) text: String,
    /// The Run whose reply this sentence speaks.
    pub(super) owner: Id,
    /// The audio container of this sentence's chunks.
    pub(super) format: SpeechAudioFormat,
    /// Whether the client was told the sentence started; a sentence that
    /// produced no audio never is.
    pub(super) announced: bool,
}

/// One waiting sentence removed when buffered audio backpressure truncates
/// the tail of a reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DroppedSentence {
    pub(super) seq: u32,
    /// Whether a synthesis task had already started for it.
    pub(super) started: bool,
    /// The Run whose reply this sentence belonged to.
    pub(super) owner: Id,
}

/// The sentences of one reply, spoken in order.
pub(super) struct Speech {
    /// The next sentence's sequence number.
    pub(super) next_seq: u32,
    /// The last sentence fully sent, or skipped.
    pub(super) sent_upto: u32,
    /// Sentences not yet sent, by sequence number.
    pub(super) waiting: BTreeMap<u32, Pending>,
    /// Sentences dropped before their turn; they are skipped, not spoken.
    pub(super) dropped: BTreeSet<u32>,
    /// The sentence whose audio goes out as it arrives.
    pub(super) head: Option<Head>,
    /// Bytes of audio held for sentences waiting their turn.
    pub(super) buffered_bytes: usize,
    /// The truncation notice queued for this reply; it is protected from
    /// tail truncation so repeated backpressure cannot drop or re-synthesize it.
    notice_seq: Option<u32>,
}

impl Speech {
    pub(super) fn new() -> Self {
        Self {
            next_seq: 1,
            sent_upto: 0,
            waiting: BTreeMap::new(),
            dropped: BTreeSet::new(),
            head: None,
            buffered_bytes: 0,
            notice_seq: None,
        }
    }

    /// Queues one sentence for speech and returns its sequence number.
    pub(super) fn push(&mut self, text: String, owner: Id) -> u32 {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.waiting.insert(
            seq,
            Pending {
                text,
                owner,
                format: SpeechAudioFormat::Pcm,
                started: false,
                chunks: VecDeque::new(),
                done: false,
                failed: None,
            },
        );
        seq
    }

    /// Queues the short truncation notice and marks it protected from tail
    /// truncation.
    pub(super) fn push_notice(&mut self, text: String, owner: Id) -> u32 {
        let seq = self.push(text, owner);
        self.notice_seq = Some(seq);
        seq
    }

    /// Whether the truncation notice still waits or is being sent.
    pub(super) fn notice_pending(&self) -> bool {
        self.notice_seq.is_some_and(|seq| {
            self.waiting.contains_key(&seq)
                || self.head.as_ref().is_some_and(|head| head.seq == seq)
        })
    }

    /// The sentences to start synthesizing, oldest first.
    pub(super) fn due(&self, slots: usize) -> impl Iterator<Item = (u32, String)> + '_ {
        self.waiting
            .iter()
            .filter(|(_, pending)| !pending.started)
            .take(slots)
            .map(|(seq, pending)| (*seq, pending.text.clone()))
    }

    /// Marks one sentence as being synthesized.
    pub(super) fn start(&mut self, seq: u32) {
        if let Some(pending) = self.waiting.get_mut(&seq) {
            pending.started = true;
        }
    }

    /// Drops the restarting Run's sentences that are not being sent; its
    /// head keeps playing, and another Run's queued reply stays intact.
    ///
    /// Returns the dropped sequence numbers so their in-flight synthesis
    /// tasks can be aborted instead of finishing and billing after a restart.
    pub(super) fn drop_unsent_for(&mut self, owner: Id) -> Vec<u32> {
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
        if self.notice_seq == Some(seq) {
            self.notice_seq = None;
        }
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

    /// Buffers audio of a sentence not being sent yet.
    ///
    /// When the buffer passes the queue limit, the earliest waiting sentences
    /// are preserved as the spoken prefix and the tail is truncated, leaving
    /// room for the conversation's short notice. Returns the dropped
    /// sentences in sequence order so their tasks can be cancelled.
    pub(super) fn buffer(
        &mut self,
        seq: u32,
        bytes: Vec<u8>,
        format: SpeechAudioFormat,
    ) -> Vec<DroppedSentence> {
        if let Some(pending) = self.waiting.get_mut(&seq) {
            pending.format = format;
            self.buffered_bytes += bytes.len();
            pending.chunks.push_back(bytes);
        }
        if self.buffered_bytes <= MAX_QUEUED_AUDIO_BYTES {
            return Vec::new();
        }
        let budget = MAX_QUEUED_AUDIO_BYTES.saturating_sub(TRUNCATION_NOTICE_RESERVE_BYTES);
        let mut dropped = Vec::new();
        while self.buffered_bytes > budget {
            let Some((&seq, pending)) = self
                .waiting
                .iter()
                .rev()
                .find(|(seq, _)| Some(**seq) != self.notice_seq)
            else {
                break;
            };
            let started = pending.started;
            let owner = pending.owner;
            self.forget(seq);
            dropped.push(DroppedSentence {
                seq,
                started,
                owner,
            });
        }
        dropped.reverse();
        dropped
    }

    /// Whether every queued sentence was sent or dropped.
    pub(super) fn drained(&self) -> bool {
        self.head.is_none() && self.waiting.is_empty()
    }
}

/// Reads the Chat's active Runs and screen waits from the authoritative
/// directory state. A new or reconnected socket starts from this snapshot so
/// an exact Run identity, not a missing event, decides whether voice is
/// allowed to send words or answer a Question.
type ChatRecordState = (HashMap<Id, RunTrack>, Vec<(Waiting, String)>);

pub(super) fn read_chat_state(server: &SpaceServer, chat: Id) -> Option<ChatRecordState> {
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
            let (summary, options, multi) = state
                .question(question)
                .map(|view| {
                    (
                        view.input.text.clone(),
                        view.input.options.clone().unwrap_or_default(),
                        view.input.multi == Some(true),
                    )
                })
                .unwrap_or_else(|| ("The Bot asks a question.".to_owned(), Vec::new(), false));
            waits.push((
                Waiting::Question {
                    run: run.id,
                    question,
                    options,
                    multi,
                },
                summary,
            ));
        } else if let Some(waiting) = &run.waiting {
            waits.push((
                Waiting::ControlRequest { run: run.id },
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
pub(super) fn wav(pcm: &[u8]) -> Vec<u8> {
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
pub(super) fn matching_option(options: &[String], text: &str) -> Option<usize> {
    let normalize = |text: &str| {
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let said = normalize(text);
    options.iter().position(|option| normalize(option) == said)
}

/// Builds the answer the listener's words give one waiting Question.
///
/// Only a single-choice Question maps the spoken words to an option index; a
/// multi-select Question or a short form keeps the spoken text alone, so the
/// authoritative answer check accepts what the person actually said.
pub(super) fn voice_decision(text: &str, options: &[String], multi: bool) -> QuestionAnswer {
    let option = if multi {
        None
    } else {
        matching_option(options, text)
    };
    QuestionAnswer::Answered {
        text: text.to_owned(),
        option,
        options: None,
        answers: None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        DroppedSentence, EchoGuard, Head, Speech, WaitSet, Waiting, matching_option,
        voice_decision, wav,
    };
    use crate::server::voice_session::{
        MAX_QUEUED_AUDIO_BYTES, PCM16_BYTES_PER_MS, TRUNCATION_NOTICE_RESERVE_BYTES,
    };
    use neha::id::Id;
    use neha::record::{
        QuestionAnswer, QuestionDecision, QuestionField, QuestionFieldKind, QuestionInput,
    };
    use neha_model_client::SpeechAudioFormat;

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
    fn a_multi_select_or_form_question_answers_by_voice_text_alone() {
        let options = vec!["Deploy now".to_owned(), "Roll back".to_owned()];
        let single = QuestionInput {
            text: "Ship?".to_owned(),
            options: Some(options.clone()),
            multi: None,
            fields: None,
            detail: None,
        };
        let decision = voice_decision("deploy now", &options, false);
        assert_eq!(
            decision,
            QuestionAnswer::Answered {
                text: "deploy now".to_owned(),
                option: Some(0),
                options: None,
                answers: None,
            }
        );
        assert!(single.validate_decision(&decision.into()).is_ok());

        // A spoken option label is only text for a multi-select Question.
        let multi = QuestionInput {
            text: "Which checks?".to_owned(),
            options: Some(options.clone()),
            multi: Some(true),
            fields: None,
            detail: None,
        };
        let decision = voice_decision("deploy now", &options, true);
        assert_eq!(
            decision,
            QuestionAnswer::Answered {
                text: "deploy now".to_owned(),
                option: None,
                options: None,
                answers: None,
            }
        );
        let decision: QuestionDecision = decision.into();
        assert!(multi.validate_decision(&decision).is_ok());

        let form = QuestionInput {
            text: "Which settings?".to_owned(),
            options: None,
            multi: None,
            fields: Some(vec![
                QuestionField {
                    id: "env".to_owned(),
                    label: "Environment".to_owned(),
                    kind: QuestionFieldKind::Choice { options },
                },
                QuestionField {
                    id: "note".to_owned(),
                    label: "Note".to_owned(),
                    kind: QuestionFieldKind::Text { placeholder: None },
                },
            ]),
            detail: None,
        };
        let decision = voice_decision("deploy now", &[], false);
        assert_eq!(
            decision,
            QuestionAnswer::Answered {
                text: "deploy now".to_owned(),
                option: None,
                options: None,
                answers: None,
            }
        );
        assert!(form.validate_decision(&decision.into()).is_ok());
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
            "a stop_work must not stop Runs while an Approval remains"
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
                    multi: false,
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
            format: SpeechAudioFormat::Pcm,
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

    #[test]
    fn backpressure_preserves_the_prefix_and_drops_the_tail_with_started_flags() {
        let mut speech = Speech::new();
        let owner = Id::new();
        for text in ["First.", "Second.", "Third.", "Fourth."] {
            speech.push(text.to_owned(), owner);
        }
        for seq in 1..=3 {
            speech.start(seq);
        }
        let chunk = 400 * 1024;
        assert!(
            speech
                .buffer(1, vec![0; chunk], SpeechAudioFormat::Pcm)
                .is_empty()
        );
        assert!(
            speech
                .buffer(2, vec![0; chunk], SpeechAudioFormat::Pcm)
                .is_empty()
        );
        let dropped = speech.buffer(3, vec![0; chunk], SpeechAudioFormat::Pcm);
        assert_eq!(
            dropped,
            vec![
                DroppedSentence {
                    seq: 3,
                    started: true,
                    owner,
                },
                DroppedSentence {
                    seq: 4,
                    started: false,
                    owner,
                },
            ],
            "the tail is dropped in sequence order; unstarted sentences report started=false"
        );
        assert!(speech.waiting.contains_key(&1));
        assert!(speech.waiting.contains_key(&2));
        assert!(!speech.waiting.contains_key(&3));
        assert!(!speech.waiting.contains_key(&4));
        assert_eq!(speech.buffered_bytes, 800 * 1024);
        assert!(speech.buffered_bytes <= MAX_QUEUED_AUDIO_BYTES - TRUNCATION_NOTICE_RESERVE_BYTES);

        let notice = speech.push("The details are in the chat.".to_owned(), owner);
        assert!(
            speech
                .buffer(notice, vec![0; 120 * 1024], SpeechAudioFormat::Pcm)
                .is_empty(),
            "the notice reserve leaves room under the hard queue limit"
        );
        assert!(speech.buffered_bytes <= MAX_QUEUED_AUDIO_BYTES);
        assert!(speech.waiting.contains_key(&notice));
    }

    #[test]
    fn buffered_audio_remembers_its_format() {
        let mut speech = Speech::new();
        let seq = speech.push("An mp3 sentence.".to_owned(), Id::new());
        assert_eq!(
            speech.waiting.get(&seq).map(|pending| pending.format),
            Some(SpeechAudioFormat::Pcm)
        );
        assert!(
            speech
                .buffer(seq, vec![0x49, 0x44], SpeechAudioFormat::Mpeg)
                .is_empty()
        );
        assert_eq!(
            speech.waiting.get(&seq).map(|pending| pending.format),
            Some(SpeechAudioFormat::Mpeg)
        );
    }

    #[test]
    fn repeated_backpressure_never_drops_or_requeues_the_notice() {
        let mut speech = Speech::new();
        let owner = Id::new();
        let prefix = speech.push("A preserved prefix.".to_owned(), owner);
        let tail = speech.push("A truncated tail.".to_owned(), owner);
        speech.start(prefix);
        speech.start(tail);
        let chunk = 600 * 1024;
        assert!(
            speech
                .buffer(prefix, vec![0; chunk], SpeechAudioFormat::Pcm)
                .is_empty()
        );
        let dropped = speech.buffer(tail, vec![0; 700 * 1024], SpeechAudioFormat::Pcm);
        assert_eq!(
            dropped,
            vec![DroppedSentence {
                seq: tail,
                started: true,
                owner,
            }],
            "the first truncation drops the queued tail"
        );
        let notice = speech.push_notice("The details are in the chat.".to_owned(), owner);
        speech.start(notice);
        assert!(
            speech
                .buffer(notice, vec![0; 4], SpeechAudioFormat::Pcm)
                .is_empty()
        );

        let dropped = speech.buffer(prefix, vec![0; chunk], SpeechAudioFormat::Pcm);
        assert_eq!(
            dropped,
            vec![DroppedSentence {
                seq: prefix,
                started: true,
                owner,
            }],
            "the second truncation drops the prefix instead of the protected notice"
        );
        assert!(speech.waiting.contains_key(&notice));
        assert!(speech.notice_pending());
        assert_eq!(speech.buffered_bytes, 4);
        assert_eq!(
            speech
                .waiting
                .get(&notice)
                .map(|pending| pending.chunks.len()),
            Some(1),
            "the notice is not dropped or re-enqueued"
        );

        let dropped = speech.buffer(
            notice,
            vec![0; MAX_QUEUED_AUDIO_BYTES],
            SpeechAudioFormat::Pcm,
        );
        assert!(dropped.is_empty(), "an oversized notice is still protected");
        assert!(speech.waiting.contains_key(&notice));
        assert!(speech.notice_pending());
    }

    #[test]
    fn an_english_or_chinese_echo_matches_its_spoken_sentence() {
        let mut guard = EchoGuard::new();
        let at = Instant::now();
        guard.remember("The weather is sunny today.", at);
        guard.remember("今天天气真的很不错。", at);
        assert!(guard.is_echo("the weather is sunny today", at + Duration::from_secs(3)));
        assert!(
            guard.is_echo("今天天气真的很不错", at + Duration::from_secs(3)),
            "punctuation and spacing do not survive recognition"
        );
        assert!(!guard.is_echo("Please check the mailbox.", at));
        assert!(!guard.is_echo("明天会下雨吗", at));
        assert!(
            !guard.is_echo("   ", at),
            "empty speech can never be an echo"
        );
    }

    #[test]
    fn the_echo_ratio_has_a_clear_threshold() {
        let mut guard = EchoGuard::new();
        let at = Instant::now();
        guard.remember("abcdefgh", at);
        // "abcdxy" shares ab, bc, cd out of 5 bigrams: exactly 0.6.
        assert!(guard.is_echo("abcdxy", at), "the threshold is inclusive");
        // "abcxyz" shares ab, bc out of 5 bigrams: 0.4.
        assert!(
            !guard.is_echo("abcxyz", at),
            "a paraphrase below the threshold is a new request"
        );
    }

    #[test]
    fn a_longer_heard_text_is_not_an_echo_even_when_every_bigram_matches() {
        let mut guard = EchoGuard::new();
        let at = Instant::now();
        guard.remember("abcabcabcabc", at);
        // 14 normalized characters: within 12 * 1.2.
        assert!(guard.is_echo("abcabcabcabcab", at));
        // 15 normalized characters: longer than 12 * 1.2.
        assert!(
            !guard.is_echo("abcabcabcabcabc", at),
            "a real follow-up is longer than the line it repeats"
        );
    }

    #[test]
    fn the_echo_window_is_ten_seconds() {
        let mut guard = EchoGuard::new();
        let at = Instant::now();
        guard.remember("The reply is ready to hear.", at);
        assert!(guard.is_echo("the reply is ready to hear", at + Duration::from_secs(10)));
        assert!(
            !guard.is_echo(
                "the reply is ready to hear",
                at + Duration::from_secs(10) + Duration::from_millis(1)
            ),
            "an older line is unlikely to still be echoing"
        );
    }

    #[test]
    fn only_the_three_most_recent_sentences_are_remembered() {
        let mut guard = EchoGuard::new();
        let at = Instant::now();
        for (offset, sentence) in [
            "Alpha bravo charlie delta.",
            "Echo foxtrot golf hotel.",
            "India juliet kilo lima.",
            "Mike november oscar papa.",
        ]
        .into_iter()
        .enumerate()
        {
            guard.remember(sentence, at + Duration::from_secs(offset as u64));
        }
        assert!(
            !guard.is_echo("Alpha bravo charlie delta.", at + Duration::from_secs(4)),
            "the oldest of four sentences is forgotten"
        );
        for sentence in [
            "Echo foxtrot golf hotel.",
            "India juliet kilo lima.",
            "Mike november oscar papa.",
        ] {
            assert!(
                guard.is_echo(sentence, at + Duration::from_secs(4)),
                "{sentence}"
            );
        }
    }

    #[test]
    fn active_aec_trusts_the_browser_and_keeps_a_repeated_sentence() {
        let mut guard = EchoGuard::new();
        let at = Instant::now();
        guard.remember("The weather is sunny today.", at);
        assert!(guard.is_echo("the weather is sunny today", at));
        guard.set_aec_active(true);
        assert!(
            !guard.is_echo("the weather is sunny today", at),
            "a listener may repeat the Bot's sentence with echo cancellation on"
        );
        guard.set_aec_active(false);
        assert!(
            guard.is_echo("the weather is sunny today", at),
            "the filter returns when the client no longer reports AEC"
        );
    }
}
