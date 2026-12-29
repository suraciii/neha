//! The cursor-based Record tail one native voice conversation follows.
//!
//! The Space's in-process event bus is a bounded broadcast, so a slow native
//! conversation can miss a `RunFinished`, an `ApprovalRequested`, or a
//! `LabsFlagSet`. This tail keeps its own cursor and reads the ordered record
//! with `events_from`; the broadcast is only a wakeup. Every page is read
//! strictly after the last applied sequence, so an event is handled once and
//! a gap in the broadcast never loses record state.

use super::*;

use neha::memory::{MemoryKind, MemoryScope};
use neha::record::{Author, EventKind, RunStatus};
use neha::seq::Seq;
use neha_record::state::State;
use neha_record::state::waits::{ActiveWait, active_waits_for_chat};
use neha_record::store::StoreError;

/// How many record events one page reads.
const TAIL_PAGE: usize = 256;

/// The most characters one Bot's owner Guidelines contribute to the Talker.
const MAX_OWNER_GUIDELINES_CHARS: usize = 4000;

/// One record event that matters to the native voice conversation.
///
/// The tail filters the record to the current Chat and the Runs it follows, so
/// the coordinator never has to decide whether an event belongs to it.
pub(super) enum TailEvent {
    /// A Run of this Chat was queued.
    RunQueued {
        run: Id,
        quiet: bool,
        eligible: bool,
    },
    /// A Run of this Chat started.
    RunStarted { run: Id, eligible: bool },
    /// A tool of a followed Run started.
    ActionStarted { run: Id, tool: Option<String> },
    /// A tool of a followed Run finished.
    ActionFinished { run: Id },
    /// A followed Run finished, with its final status and reply Message.
    RunFinished {
        run: Id,
        status: Option<RunStatus>,
        reply: Option<Id>,
    },
    /// A Run opened a wait the screen owns, or the sole Question voice answers.
    WaitRequested { wait: Waiting, summary: String },
    /// A Run's wait ended on screen or at a deadline.
    WaitResolved { run: Id },
    /// A User Message another client or channel wrote in this Chat.
    MessageAdded { text: String },
    /// A Labs override changed; the coordinator re-evaluates the voice flags.
    LabsFlagSet,
}

/// The ordered tail of one Chat's record events.
pub(super) struct RecordTail {
    server: Arc<SpaceServer>,
    chat: Id,
    account: Id,
    cursor: Seq,
    /// Command identifiers this conversation wrote itself, so its own
    /// Messages are not injected back into the Talker as external context.
    own_commands: BTreeSet<Id>,
    /// Message identifiers this conversation wrote itself.
    own_messages: BTreeSet<Id>,
    /// The Runs this conversation follows, including quiet and Subagent Runs.
    tracked: BTreeSet<Id>,
}

impl RecordTail {
    /// Builds a tail that starts after `cursor`.
    ///
    /// The caller subscribes to [`SpaceServer::events`] and reads `cursor`
    /// from the record before the first [`Self::poll`]; starting after the
    /// read means no event between the subscribe and the first page is lost.
    pub(super) fn new(server: Arc<SpaceServer>, chat: Id, account: Id, cursor: Seq) -> Self {
        Self {
            server,
            chat,
            account,
            cursor,
            own_commands: BTreeSet::new(),
            own_messages: BTreeSet::new(),
            tracked: BTreeSet::new(),
        }
    }

    /// Remembers a command this conversation issued.
    pub(super) fn mark_own_command(&mut self, command: Id) {
        self.own_commands.insert(command);
    }

    /// Remembers the Messages this conversation wrote under one command.
    pub(super) fn mark_own_messages(&mut self, messages: impl IntoIterator<Item = Id>) {
        for message in messages {
            self.own_messages.insert(message);
        }
    }

    /// Follows one Run even before its queue or start event reaches the tail.
    pub(super) fn track_run(&mut self, run: Id) {
        self.tracked.insert(run);
    }

    /// Marks the Runs present when the conversation opened as followed.
    pub(super) fn track_runs(&mut self, runs: impl IntoIterator<Item = Id>) {
        for run in runs {
            self.tracked.insert(run);
        }
    }

    /// Reads every record event after the cursor, page by page, and returns
    /// the ones that belong to this conversation in record order.
    ///
    /// A physical row whose presentation kind this build cannot decode keeps
    /// its sequence and is skipped, so the cursor still advances past it. A
    /// cursor the retention floor passed is moved to the end of the record;
    /// the caller refreshes the authoritative wait state from projection.
    pub(super) async fn poll(&mut self) -> Result<Vec<TailEvent>, StoreError> {
        let mut out = Vec::new();
        loop {
            let before = self.cursor;
            let page = match self.server.store.events_from(self.cursor, TAIL_PAGE).await {
                Ok(page) => page,
                Err(StoreError::CursorExpired { .. }) => {
                    // The record pruned events before the floor. Nothing in
                    // between can be replayed, so resume at the end and let
                    // the coordinator rebuild wait state from the projection.
                    self.cursor = self.server.store.last_seq().await?;
                    return Ok(out);
                }
                Err(error) => return Err(error),
            };
            for event in page.events {
                if event.seq <= self.cursor {
                    continue;
                }
                self.cursor = event.seq;
                if let Some(tail) = self.classify(&event) {
                    out.push(tail);
                }
            }
            if page.next > self.cursor {
                self.cursor = page.next;
            }
            // No page advanced the cursor: the tail caught up. A short page
            // that still advanced is followed by one more read, which returns
            // the same cursor and ends the loop.
            if self.cursor == before {
                break;
            }
        }
        Ok(out)
    }

    /// Converts one record event into a tail event, or `None` when it is not
    /// this conversation's business.
    fn classify(&mut self, event: &Event) -> Option<TailEvent> {
        let run = id_at(&event.data, "run");
        let in_chat = id_at(&event.data, "chat") == Some(self.chat);
        let tracked = run.is_some_and(|run| self.tracked.contains(&run));
        match event.kind {
            EventKind::RunQueued if in_chat => {
                let run = run?;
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
                self.tracked.insert(run);
                Some(TailEvent::RunQueued {
                    run,
                    quiet,
                    eligible,
                })
            }
            EventKind::RunStarted if in_chat => {
                let run = run?;
                let subagent = id_at(&event.data, "subagent");
                let eligible = subagent.is_none();
                self.tracked.insert(run);
                Some(TailEvent::RunStarted { run, eligible })
            }
            EventKind::ActionStarted if tracked => Some(TailEvent::ActionStarted {
                run: run?,
                tool: str_at(&event.data, "tool"),
            }),
            EventKind::ActionFinished if tracked => Some(TailEvent::ActionFinished { run: run? }),
            EventKind::RunFinished if tracked => {
                let run = run?;
                self.tracked.remove(&run);
                Some(TailEvent::RunFinished {
                    run,
                    status: serde_json::from_value::<RunStatus>(event.data["status"].clone()).ok(),
                    reply: id_at(&event.data, "reply"),
                })
            }
            EventKind::ApprovalRequested if tracked => {
                let run = run?;
                let summary = str_at(&event.data, "summary")
                    .unwrap_or_else(|| "The Bot asks to allow an action.".to_owned());
                Some(TailEvent::WaitRequested {
                    wait: Waiting::Approval { run },
                    summary,
                })
            }
            EventKind::QuestionRequested if in_chat => {
                let run = run?;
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
                let question = id_at(&event.data, "question")?;
                self.tracked.insert(run);
                Some(TailEvent::WaitRequested {
                    wait: Waiting::Question {
                        run,
                        question,
                        options,
                        multi,
                    },
                    summary,
                })
            }
            EventKind::VaultRequested if tracked => {
                let run = run?;
                let summary = str_at(&event.data, "name").map_or_else(
                    || "The Bot needs a credential.".to_owned(),
                    |name| format!("The Bot needs a credential: {name}."),
                );
                Some(TailEvent::WaitRequested {
                    wait: Waiting::Credential { run },
                    summary,
                })
            }
            EventKind::RunWaiting if tracked => {
                let run = run?;
                let summary = str_at(&event.data, "text")
                    .unwrap_or_else(|| "The Bot waits for the screen.".to_owned());
                Some(TailEvent::WaitRequested {
                    wait: Waiting::ControlRequest { run },
                    summary,
                })
            }
            EventKind::RunResumed
            | EventKind::ApprovalDecided
            | EventKind::ApprovalExpired
            | EventKind::QuestionDecided
            | EventKind::QuestionExpired
            | EventKind::VaultAnswered
            | EventKind::VaultDeclined
            | EventKind::VaultRequestGranted
            | EventKind::CredentialExpired => run.map(|run| TailEvent::WaitResolved { run }),
            EventKind::MessageAdded if in_chat => {
                // Only a person's Message is external context. A Bot reply is
                // reported through its Run's `RunFinished`, so injecting it
                // here would repeat it.
                if !matches!(event.author, Author::User(_)) {
                    return None;
                }
                let message = id_at(&event.data, "message")?;
                let own = self.own_messages.contains(&message)
                    || event
                        .command
                        .is_some_and(|command| self.own_commands.contains(&command));
                if own {
                    return None;
                }
                let text = str_at(&event.data, "text")?;
                Some(TailEvent::MessageAdded { text })
            }
            EventKind::LabsFlagSet => {
                let key = event.data.get("key").and_then(Value::as_str)?;
                if key != neha::flags::FeatureFlag::VoiceRealtime.meta().key
                    && key != neha::flags::FeatureFlag::VoiceLiveTalker.meta().key
                {
                    return None;
                }
                let user = id_at(&event.data, "user");
                if user.is_some_and(|user| user != self.account) {
                    return None;
                }
                Some(TailEvent::LabsFlagSet)
            }
            _ => None,
        }
    }
}

/// Reads the Chat's authoritative safety state for the native coordinator.
///
/// Runs come from the projected directory, waits from the single
/// [`active_waits_for_chat`] authority. The wait summaries follow the same
/// wording the Cascade conversation uses so the client renders one card
/// regardless of engine.
pub(super) fn chat_safety_state(
    server: &SpaceServer,
    chat: Id,
) -> Option<(HashMap<Id, RunTrack>, WaitSet)> {
    let state = server.state.read().ok()?;
    let mut runs = HashMap::new();
    for run in state.chat_all_active_runs(chat) {
        runs.insert(
            run.id,
            RunTrack::new(
                run.quiet,
                speak_eligible(run.quiet, run.subagent, run.origin),
            ),
        );
    }
    let waits = waits_from_state(&state, chat);
    Some((runs, waits))
}

/// Projects one Run's authoritative active wait into the conversation's wait
/// and the one-sentence summary the Dock shows.
pub(super) fn waiting_from_active(state: &State, run: Id, active: ActiveWait) -> (Waiting, String) {
    match active {
        ActiveWait::Approval(_) => (
            Waiting::Approval { run },
            "The Bot asks to allow an action.".to_owned(),
        ),
        ActiveWait::VaultRequest(_) => (
            Waiting::Credential { run },
            "The Bot needs a credential.".to_owned(),
        ),
        ActiveWait::Screen(screen) => (
            Waiting::ControlRequest { run },
            screen
                .text
                .clone()
                .unwrap_or_else(|| "The Bot waits for the screen.".to_owned()),
        ),
        ActiveWait::Question(question) => {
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
            (
                Waiting::Question {
                    run,
                    question,
                    options,
                    multi,
                },
                summary,
            )
        }
    }
}

/// Projects one Chat's active waits into the conversation's wait set.
pub(super) fn waits_from_state(state: &State, chat: Id) -> WaitSet {
    let mut waits = WaitSet::default();
    for (run, active) in active_waits_for_chat(state, chat) {
        let (waiting, summary) = waiting_from_active(state, run, active);
        waits.insert(waiting, summary);
    }
    waits
}

/// A bounded copy of one Bot's owner Guidelines for the Talker instructions.
pub(super) async fn owner_guidelines(server: &SpaceServer, bot: Id) -> Result<String, StoreError> {
    let memories = server
        .store
        .reader()
        .bot_memories_where(bot, true, Some(MemoryKind::Rule), Some(MemoryScope::Owner))
        .await?;
    let mut text = String::new();
    for memory in memories {
        if memory.text.trim().is_empty() {
            continue;
        }
        if text.is_empty() {
            text.push_str("- ");
        } else {
            text.push_str("\n- ");
        }
        text.push_str(memory.text.trim());
        if text.chars().count() >= MAX_OWNER_GUIDELINES_CHARS {
            break;
        }
    }
    Ok(truncate_chars(&text, MAX_OWNER_GUIDELINES_CHARS))
}

/// Truncates `text` to at most `limit` characters, appending an ellipsis only
/// when something was dropped.
pub(super) fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let kept: String = text.chars().take(limit.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// A short extraction of the owner Guidelines for the unit tests.
#[cfg(test)]
mod tests {
    use super::{truncate_chars, waits_from_state};
    use neha::id::Id;
    use neha_record::state::State;

    #[test]
    fn truncation_keeps_the_limit() {
        assert_eq!(truncate_chars("hello", 5), "hello");
        assert_eq!(truncate_chars("hello world", 5), "hell…");
    }

    #[test]
    fn an_empty_state_has_no_waits() {
        let state = State::default();
        assert!(waits_from_state(&state, Id::new()).is_empty());
    }
}
