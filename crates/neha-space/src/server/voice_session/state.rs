//! The conversation's bookkeeping: what the loop reads from its tasks,
//! the listener's utterance, the followed Runs and their screen waits,
//! and the sentences queued for speech.

use super::*;

use neha::record::QuestionAnswer;

/// One frame the client sends; `type` decides the rest.
#[derive(Debug, Deserialize)]
pub(super) struct ClientFrame {
    #[serde(rename = "type")]
    pub(super) kind: String,
    #[serde(default)]
    pub(super) mode: Option<String>,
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
    },
    /// The sentence's synthesis ended.
    Done {
        epoch: u64,
        seq: u32,
        result: Result<(), TtsFailure>,
    },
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
    /// A quiet Watcher check: no speech, no working state, and a barge-in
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
    pub(super) fn frame(&self) -> Value {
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
    /// Whether the client was told the sentence started; a sentence that
    /// produced no audio never is.
    pub(super) announced: bool,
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
                started: false,
                chunks: VecDeque::new(),
                done: false,
                failed: None,
            },
        );
        seq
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
    pub(super) fn buffer(&mut self, seq: u32, bytes: Vec<u8>) {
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
    use super::{Head, Speech, WaitSet, Waiting, matching_option, voice_decision, wav};
    use crate::server::voice_session::PCM16_BYTES_PER_MS;
    use neha::id::Id;
    use neha::record::{
        QuestionAnswer, QuestionDecision, QuestionField, QuestionFieldKind, QuestionInput,
    };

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
