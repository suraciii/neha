//! The cursor-based Record tail one native voice conversation follows.
//!
//! The Space's in-process event bus is a bounded broadcast, so a slow native
//! conversation can miss a `RunFinished`, an `ApprovalRequested`, or a
//! `LabsFlagSet`. This tail keeps its own cursor and reads the ordered record
//! with `events_from`; the broadcast is only a wakeup. Every page is read
//! strictly after the last applied sequence, so an event is handled once and
//! a gap in the broadcast never loses record state.

use super::*;

use futures_util::future::BoxFuture;
use neha::memory::{MemoryKind, MemoryScope};
use neha::record::{
    Author, EventKind, RunResumeReason, RunStatus, RunWaitReason, ScreenControlAction,
};
use neha::seq::Seq;
use neha_record::state::State;
use neha_record::state::waits::{ActiveWait, active_waits_for_chat};
use neha_record::store::{EventPage, RecordBackend, StoreError};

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
    /// A Run stood aside because a listener holds its screen's control.
    ControlWaiting { run: Id },
    /// A Run resumed after a listener's screen control ended.
    ControlResumed { run: Id },
    /// The Bot's screen control changed.
    ScreenControl {
        /// Whether a listener holds the screen right now.
        controlled: bool,
        /// The screen session that claimed it, when the action was a claim.
        session: Option<String>,
    },
    /// A Run's wait ended on screen or at a deadline.
    WaitResolved { run: Id },
    /// A User Message another client or channel wrote in this Chat.
    MessageAdded { text: String },
    /// A Labs override changed; the coordinator re-evaluates the voice flags.
    LabsFlagSet,
}

/// One page of filtered tail events and whether the cursor had to skip
/// events the record already pruned.
pub(super) struct TailPage {
    /// The events that belong to this conversation, in record order.
    pub(super) events: Vec<TailEvent>,
    /// Whether the retention floor passed the cursor, so the coordinator must
    /// rebuild its authoritative safety state from the projection.
    pub(super) resynced: bool,
}

/// The ordered event source the tail pages through.
///
/// Kept as a small trait so the paging, dedupe, and cursor-expiry rules are
/// unit-testable without a Space record.
trait TailSource: Send + Sync {
    fn events_from<'a>(
        &'a self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'a, Result<EventPage, StoreError>>;
    fn last_seq<'a>(&'a self) -> BoxFuture<'a, Result<Seq, StoreError>>;
}

/// The Space record as an ordered event source.
struct ServerTail {
    record: Arc<dyn RecordBackend>,
}

impl TailSource for ServerTail {
    fn events_from<'a>(
        &'a self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'a, Result<EventPage, StoreError>> {
        self.record.events_from(cursor, limit)
    }

    fn last_seq<'a>(&'a self) -> BoxFuture<'a, Result<Seq, StoreError>> {
        self.record.last_seq()
    }
}

/// The ordered tail of one Chat's record events.
pub(super) struct RecordTail {
    source: Arc<dyn TailSource>,
    /// The Space whose projection resolves the Bot's current Home Computer;
    /// unit tests without a Space supply `home_computer` instead.
    server: Option<Arc<SpaceServer>>,
    chat: Id,
    bot: Id,
    account: Id,
    /// The Home Computer a test attaches when no Space server is present.
    home_computer: Option<Id>,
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
    pub(super) fn new(
        server: Arc<SpaceServer>,
        chat: Id,
        bot: Id,
        account: Id,
        cursor: Seq,
    ) -> Self {
        Self::from_source(
            Arc::new(ServerTail {
                record: server.store.record(),
            }),
            Some(server),
            chat,
            bot,
            account,
            None,
            cursor,
        )
    }

    /// Builds a tail over any ordered event source.
    fn from_source(
        source: Arc<dyn TailSource>,
        server: Option<Arc<SpaceServer>>,
        chat: Id,
        bot: Id,
        account: Id,
        home_computer: Option<Id>,
        cursor: Seq,
    ) -> Self {
        Self {
            source,
            server,
            chat,
            bot,
            account,
            home_computer,
            cursor,
            own_commands: BTreeSet::new(),
            own_messages: BTreeSet::new(),
            tracked: BTreeSet::new(),
        }
    }

    /// The Bot's Home Computer when it is a Local Computer (whose single
    /// physical screen is shared across Bots on that machine), or the test
    /// override when no Space server is attached. Shared Hosted Computers give
    /// each Bot its own virtual screen, so cross-Bot events never match them.
    fn shared_local_computer(&self) -> Option<Id> {
        self.home_computer.or_else(|| {
            let server = self.server.as_ref()?;
            let state = server.state.read().ok()?;
            let computer_id = state.bots.get(&self.bot)?.computer;
            let computer = state.computers.get(&computer_id)?;
            (computer.kind == "local").then_some(computer_id)
        })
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
    pub(super) async fn poll(&mut self) -> Result<TailPage, StoreError> {
        let mut out = Vec::new();
        loop {
            let before = self.cursor;
            let page = match self.source.events_from(self.cursor, TAIL_PAGE).await {
                Ok(page) => page,
                Err(StoreError::CursorExpired { .. }) => {
                    // The record pruned events before the floor. Nothing in
                    // between can be replayed, so resume at the end and tell
                    // the coordinator to rebuild wait state from the
                    // projection; a wait in the pruned range must not linger.
                    self.cursor = self.source.last_seq().await?;
                    return Ok(TailPage {
                        events: out,
                        resynced: true,
                    });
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
        Ok(TailPage {
            events: out,
            resynced: false,
        })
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
                // A background Run's Question is not a voice wait: the Card
                // stays on screen while the listener keeps talking.
                if let Some(server) = self.server.as_ref() {
                    let state = server.state.read().ok()?;
                    let run_view = state.runs.get(&run)?;
                    if !question_answerable_by_voice(&state, run_view) {
                        return None;
                    }
                }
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
                let reason = event
                    .data
                    .get("reason")
                    .and_then(|value| serde_json::from_value::<RunWaitReason>(value.clone()).ok());
                if reason == Some(RunWaitReason::Control) {
                    // A listener holds the screen: the Run stands aside but
                    // no card renders and the microphone stays live.
                    return Some(TailEvent::ControlWaiting { run });
                }
                let summary = str_at(&event.data, "text")
                    .unwrap_or_else(|| "The Bot waits for the screen.".to_owned());
                Some(TailEvent::WaitRequested {
                    wait: Waiting::ControlRequest { run },
                    summary,
                })
            }
            EventKind::RunResumed => {
                let run = run?;
                let reason = event.data.get("reason").and_then(|value| {
                    serde_json::from_value::<RunResumeReason>(value.clone()).ok()
                });
                match reason {
                    Some(RunResumeReason::Control | RunResumeReason::ControlRequestAccepted) => {
                        Some(TailEvent::ControlResumed { run })
                    }
                    _ => Some(TailEvent::WaitResolved { run }),
                }
            }
            EventKind::ScreenControl => {
                let change = screen_control_change(
                    event,
                    self.bot,
                    self.account,
                    self.shared_local_computer(),
                )?;
                Some(TailEvent::ScreenControl {
                    controlled: change.controlled,
                    session: change.session,
                })
            }
            EventKind::ApprovalDecided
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

/// One accepted `ScreenControl` event's effect on this listener.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ScreenControlChange {
    /// Whether the listener's account now holds the screen.
    pub(super) controlled: bool,
    /// The session that now holds or just released the screen.
    pub(super) session: Option<String>,
}

/// Returns the listener-visible change of one `ScreenControl` event, when it
/// belongs to this conversation's account and the Bot's Home Computer.
///
/// A shared Local Computer has one desktop: our account holding control of
/// another Bot on the same Computer is the same listener control, so the
/// event matches by its Home Computer rather than only the Bot id. Another
/// account's control is not this listener's and is ignored, matching the
/// account-centric `screen_control_snapshot`. A record written before the
/// event carried `computer` falls back to matching the Bot.
///
/// A move ends the control of the Computer the Bot just left, so its
/// `moved` event still names that old Computer; it reaches the listener of
/// the same Bot whichever Computer the Bot now has. Every other action
/// matches the Bot's current Home Computer, or the Bot itself for a record
/// written before events carried `computer`.
pub(super) fn screen_control_change(
    event: &Event,
    bot: Id,
    account: Id,
    shared_local_computer: Option<Id>,
) -> Option<ScreenControlChange> {
    if event.kind != EventKind::ScreenControl {
        return None;
    }
    if id_at(&event.data, "controller") != Some(account) {
        return None;
    }
    let event_bot = id_at(&event.data, "bot")?;
    let action: ScreenControlAction =
        serde_json::from_value(event.data.get("action")?.clone()).ok()?;
    let belongs = if action == ScreenControlAction::Moved {
        event_bot == bot
    } else {
        match (shared_local_computer, id_at(&event.data, "computer")) {
            (Some(local), Some(computer)) => computer == local,
            _ => event_bot == bot,
        }
    };
    if !belongs {
        return None;
    }
    Some(ScreenControlChange {
        controlled: matches!(action, ScreenControlAction::Claimed),
        session: str_at(&event.data, "session"),
    })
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
///
/// A Run that stands aside because a listener holds the screen's control is
/// not a wait card: voice stays live, the microphone stays open, and smalltalk
/// still records. Only an unanswered takeover request is a `control_request`
/// wait.
pub(super) fn waiting_from_active(
    state: &State,
    run: Id,
    active: ActiveWait,
) -> Option<(Waiting, String)> {
    match active {
        ActiveWait::Approval(_) => Some((
            Waiting::Approval { run },
            "The Bot asks to allow an action.".to_owned(),
        )),
        ActiveWait::VaultRequest(_) => Some((
            Waiting::Credential { run },
            "The Bot needs a credential.".to_owned(),
        )),
        ActiveWait::Screen(screen) => {
            if screen.reason != RunWaitReason::ControlRequest {
                return None;
            }
            Some((
                Waiting::ControlRequest { run },
                screen
                    .text
                    .clone()
                    .unwrap_or_else(|| "The Bot waits for the screen.".to_owned()),
            ))
        }
        ActiveWait::Question(question) => {
            let run_view = state.runs.get(&run)?;
            if !question_answerable_by_voice(state, run_view) {
                return None;
            }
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
            Some((
                Waiting::Question {
                    run,
                    question,
                    options,
                    multi,
                },
                summary,
            ))
        }
    }
}

/// Projects one Chat's active waits into the conversation's wait set.
pub(super) fn waits_from_state(state: &State, chat: Id) -> WaitSet {
    let mut waits = WaitSet::default();
    for (run, active) in active_waits_for_chat(state, chat) {
        if let Some((waiting, summary)) = waiting_from_active(state, run, active) {
            waits.insert(waiting, summary);
        }
    }
    waits
}

/// The Screen-control view of the Bot's screen while the voice conversation
/// is open.
///
/// A listener holding control pauses the Bot's Runs without rendering a wait
/// card; this state lets the Talker distinguish that from every screen wait
/// and know which internal session it opened when it paused the screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ScreenControlState {
    /// Whether a listener currently holds the Bot's screen.
    pub(super) controlled: bool,
    /// The Runs standing aside with `reason = control`.
    pub(super) paused_runs: BTreeSet<Id>,
    /// The control-only session the Talker opened to pause the screen.
    pub(super) voice_session: Option<String>,
}

/// Rebuilds the Screen-control state from the projection and live holds.
pub(super) fn screen_control_state(
    server: &SpaceServer,
    chat: Id,
    bot: Id,
    account: Id,
) -> Option<ScreenControlState> {
    let context = server.command_context();
    let snapshot =
        crate::commands::screen_control_snapshot(&context.workspace_env(), account, bot)?;
    let chat_runs: BTreeSet<Id> = {
        let state = server.state.read().ok()?;
        state
            .chat_all_active_runs(chat)
            .into_iter()
            .map(|run| run.id)
            .collect()
    };
    let paused_runs = snapshot
        .paused_runs
        .into_iter()
        .filter(|run| chat_runs.contains(run))
        .collect();
    Some(ScreenControlState {
        controlled: snapshot.controlled,
        paused_runs,
        voice_session: None,
    })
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

/// Focused tests for the tail's paging, cursor-expiry, filtering, and dedupe.
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use neha::id::Id;
    use neha::record::{Author, Event, EventKind};
    use neha::time::Timestamp;
    use neha_record::state::State;

    /// A scripted event source that records every cursor it is asked for.
    struct FakeTail {
        pages: Mutex<VecDeque<Result<EventPage, StoreError>>>,
        last_seq: Seq,
        cursors: Mutex<Vec<Seq>>,
        calls: AtomicUsize,
    }

    impl FakeTail {
        fn new(pages: Vec<Result<EventPage, StoreError>>, last_seq: Seq) -> Arc<Self> {
            Arc::new(Self {
                pages: Mutex::new(pages.into()),
                last_seq,
                cursors: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
            })
        }

        fn cursors(&self) -> Vec<Seq> {
            self.cursors.lock().unwrap().clone()
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl TailSource for FakeTail {
        fn events_from<'a>(
            &'a self,
            cursor: Seq,
            _limit: usize,
        ) -> BoxFuture<'a, Result<EventPage, StoreError>> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.cursors.lock().unwrap().push(cursor);
                match self.pages.lock().unwrap().pop_front() {
                    Some(page) => page,
                    None => Ok(EventPage {
                        events: Vec::new(),
                        next: cursor,
                    }),
                }
            })
        }

        fn last_seq<'a>(&'a self) -> BoxFuture<'a, Result<Seq, StoreError>> {
            Box::pin(async move { Ok(self.last_seq) })
        }
    }

    fn seq(value: i64) -> Seq {
        Seq::from_i64(value).unwrap()
    }

    fn event(at: i64, kind: EventKind, data: Value) -> Event {
        Event {
            seq: Seq::from_i64(at).unwrap(),
            kind,
            version: 1,
            at: Timestamp::from_microseconds(0).unwrap(),
            author: Author::Bot(Id::new()),
            acting: None,
            command: None,
            data,
        }
    }

    fn user_message(seq: i64, chat: Id, message: Id, text: &str) -> Event {
        let mut event = event(
            seq,
            EventKind::MessageAdded,
            serde_json::json!({"message": message, "chat": chat, "text": text}),
        );
        event.author = Author::User(Id::new());
        event
    }

    fn tail(source: Arc<FakeTail>, chat: Id, account: Id) -> RecordTail {
        RecordTail::from_source(source, None, chat, Id::new(), account, None, Seq::ZERO)
    }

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

    #[test]
    fn background_questions_are_not_voice_waits() {
        use crate::commands::fixtures::run_view;
        use neha::record::{QuestionInput, RunOrigin};
        use neha_record::state::{QuestionView, RunStatus};

        let cases = [
            (RunOrigin::User, None, false, true),
            (RunOrigin::User, Some(Id::new()), false, false),
            (RunOrigin::User, None, true, false),
            (RunOrigin::Automation, None, false, false),
            (RunOrigin::ProcessEvent, None, false, false),
            (RunOrigin::BoardTask, None, false, false),
        ];
        for (origin, subagent, quiet, expected) in cases {
            let chat = Id::new();
            let run = Id::new();
            let question = Id::new();
            let mut state = State::default();
            let mut view = run_view(None);
            view.id = run;
            view.chat = chat;
            view.origin = origin;
            view.subagent = subagent;
            view.quiet = quiet;
            view.status = RunStatus::Waiting;
            view.question = Some(question);
            state.runs.insert(run, view);
            state.questions.insert(
                question,
                QuestionView {
                    question,
                    message: Id::new(),
                    run,
                    chat,
                    bot: Id::new(),
                    acting: Id::new(),
                    step: 1,
                    index: 0,
                    call: "ask".to_owned(),
                    input: QuestionInput {
                        text: "Pick one".to_owned(),
                        options: None,
                        multi: None,
                        fields: None,
                        detail: None,
                    },
                    decision: None,
                    answer: None,
                    expired: false,
                    closed: false,
                    expires_at: None,
                    seq: Seq::from_i64(3).unwrap(),
                },
            );
            let waits = waits_from_state(&state, chat);
            assert_eq!(
                waits.only_question(),
                expected,
                "{origin:?} subagent={subagent:?} quiet={quiet} voice answerability"
            );
            assert_eq!(waits.is_empty(), !expected);
        }
    }

    #[tokio::test]
    async fn pages_past_a_gap_until_the_cursor_stops_advancing() {
        let chat = Id::new();
        let account = Id::new();
        let bot = Id::new();
        let run = Id::new();
        let source = FakeTail::new(
            vec![
                Ok(EventPage {
                    events: vec![
                        event(
                            2,
                            EventKind::RunQueued,
                            serde_json::json!({"run": run, "chat": chat, "bot": bot}),
                        ),
                        event(
                            5,
                            EventKind::ActionStarted,
                            serde_json::json!({"run": run, "chat": chat, "tool": "shell"}),
                        ),
                    ],
                    next: seq(5),
                }),
                Ok(EventPage {
                    events: vec![event(
                        6,
                        EventKind::ActionFinished,
                        serde_json::json!({"run": run, "chat": chat}),
                    )],
                    next: seq(6),
                }),
                Ok(EventPage {
                    events: Vec::new(),
                    next: seq(6),
                }),
            ],
            seq(6),
        );
        let mut tail = tail(Arc::clone(&source), chat, account);
        let page = tail.poll().await.unwrap();
        assert!(!page.resynced);
        assert_eq!(page.events.len(), 3);
        assert!(matches!(page.events[0], TailEvent::RunQueued { run: r, .. } if r == run));
        assert!(matches!(page.events[1], TailEvent::ActionStarted { run: r, .. } if r == run));
        assert!(matches!(page.events[2], TailEvent::ActionFinished { run: r } if r == run));
        assert_eq!(
            source.cursors(),
            vec![Seq::ZERO, seq(5), seq(6)],
            "each page starts strictly after the last applied sequence"
        );
        // Caught up: another poll reads once from the final cursor and stops.
        let empty = tail.poll().await.unwrap();
        assert!(empty.events.is_empty());
        assert!(!empty.resynced);
        assert_eq!(source.cursors().last().copied(), Some(seq(6)));
    }

    #[tokio::test]
    async fn a_pruned_cursor_resumes_at_the_end_and_asks_for_a_resync() {
        let chat = Id::new();
        let account = Id::new();
        let source = FakeTail::new(
            vec![Err(StoreError::CursorExpired {
                cursor: Seq::ZERO,
                floor_seq: seq(8),
            })],
            seq(12),
        );
        let mut tail = tail(Arc::clone(&source), chat, account);
        let page = tail.poll().await.unwrap();
        assert!(
            page.resynced,
            "the caller must refresh waits from projection"
        );
        assert!(page.events.is_empty());
        let next = tail.poll().await.unwrap();
        assert!(!next.resynced);
        assert_eq!(
            source.cursors(),
            vec![Seq::ZERO, seq(12)],
            "the cursor jumped to the record end after the expiry"
        );
        assert_eq!(source.calls(), 2);
    }

    #[tokio::test]
    async fn screen_control_is_not_a_wait_card() {
        let chat = Id::new();
        let bot = Id::new();
        let account = Id::new();
        let run = Id::new();
        let other_bot = Id::new();
        let other_account = Id::new();
        let computer = Id::new();
        let other_computer = Id::new();
        let events = vec![
            event(
                1,
                EventKind::RunQueued,
                serde_json::json!({"run": run, "chat": chat, "bot": bot}),
            ),
            // The listener holds the screen: paused, no card.
            event(
                2,
                EventKind::RunWaiting,
                serde_json::json!({"run": run, "reason": "control"}),
            ),
            // A takeover request still is a wait card.
            event(
                3,
                EventKind::RunWaiting,
                serde_json::json!({
                    "run": run,
                    "reason": "control_request",
                    "text": "Please take over the screen.",
                    "request": Id::new(),
                }),
            ),
            event(
                4,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "voice-session",
                    "bot": bot,
                    "computer": computer,
                    "controller": account,
                    "action": "claimed",
                }),
            ),
            // Another Bot on another Computer is not this conversation's business.
            event(
                5,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "other",
                    "bot": other_bot,
                    "computer": other_computer,
                    "controller": account,
                    "action": "claimed",
                }),
            ),
            // Another account's screen control on the same Bot is ignored.
            event(
                6,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "foreign-session",
                    "bot": bot,
                    "controller": other_account,
                    "action": "claimed",
                }),
            ),
            event(
                7,
                EventKind::RunResumed,
                serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "instruction": "The screen is yours again.",
                }),
            ),
            event(
                8,
                EventKind::RunWaiting,
                serde_json::json!({
                    "run": run,
                    "reason": "control_request",
                    "text": "Take over.",
                    "request": Id::new(),
                }),
            ),
            event(
                9,
                EventKind::RunResumed,
                serde_json::json!({
                    "run": run,
                    "reason": "control_request_declined",
                    "instruction": "Continue without the listener.",
                }),
            ),
            event(
                10,
                EventKind::RunWaiting,
                serde_json::json!({"run": run, "reason": "control"}),
            ),
            event(
                11,
                EventKind::RunResumed,
                serde_json::json!({
                    "run": run,
                    "reason": "control_request_accepted",
                    "instruction": "The screen is yours again.",
                }),
            ),
            event(
                12,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "voice-session",
                    "bot": bot,
                    "computer": computer,
                    "controller": account,
                    "action": "released",
                }),
            ),
        ];
        let source = FakeTail::new(
            vec![Ok(EventPage {
                events,
                next: seq(12),
            })],
            seq(12),
        );
        let mut tail =
            RecordTail::from_source(source, None, chat, bot, account, Some(computer), Seq::ZERO);
        let page = tail.poll().await.unwrap();
        let labels: Vec<&str> = page
            .events
            .iter()
            .map(|event| match event {
                TailEvent::RunQueued { .. } => "queued",
                TailEvent::ControlWaiting { run: r } => {
                    assert_eq!(*r, run);
                    "paused"
                }
                TailEvent::WaitRequested { wait, .. } => {
                    assert!(matches!(wait, Waiting::ControlRequest { run: r } if *r == run));
                    "wait"
                }
                TailEvent::ControlResumed { run: r } => {
                    assert_eq!(*r, run);
                    "resumed"
                }
                TailEvent::WaitResolved { run: r } => {
                    assert_eq!(*r, run);
                    "resolved"
                }
                TailEvent::ScreenControl {
                    controlled,
                    session,
                } => {
                    assert_eq!(session.as_deref(), Some("voice-session"));
                    if *controlled { "claimed" } else { "released" }
                }
                _ => panic!("unexpected tail event"),
            })
            .collect();
        assert_eq!(
            labels,
            vec![
                "queued", "paused", "wait", "claimed", "resumed", "wait", "resolved", "paused",
                "resumed", "released",
            ],
            "control pauses are not cards; only takeover requests are waits"
        );
    }

    #[tokio::test]
    async fn screen_control_syncs_by_home_computer_and_listening_account_only() {
        let chat = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let account = Id::new();
        let other_account = Id::new();
        let computer = Id::new();
        let other_computer = Id::new();
        let events = vec![
            // The same account controlling another Bot on the shared Home
            // Computer is this listener's control.
            event(
                1,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "shared-session",
                    "bot": other_bot,
                    "computer": computer,
                    "controller": account,
                    "action": "claimed",
                }),
            ),
            // Another account's control of that same Computer is not.
            event(
                2,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "foreign-session",
                    "bot": other_bot,
                    "computer": computer,
                    "controller": other_account,
                    "action": "claimed",
                }),
            ),
            // Another Computer's screen is not this Chat's Home Computer.
            event(
                3,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "elsewhere",
                    "bot": bot,
                    "computer": other_computer,
                    "controller": account,
                    "action": "claimed",
                }),
            ),
            // The shared control our account held is released.
            event(
                4,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "shared-session",
                    "bot": other_bot,
                    "computer": computer,
                    "controller": account,
                    "action": "released",
                }),
            ),
            // A record written before events carried the Computer matches the
            // Bot instead.
            event(
                5,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "legacy-session",
                    "bot": bot,
                    "controller": account,
                    "action": "expired",
                }),
            ),
            event(
                6,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "legacy-other",
                    "bot": other_bot,
                    "controller": account,
                    "action": "claimed",
                }),
            ),
            // A move ends the control of the Computer this Bot just left:
            // the event still names the old Computer.
            event(
                7,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "moved-session",
                    "bot": bot,
                    "computer": other_computer,
                    "controller": account,
                    "action": "moved",
                }),
            ),
            // Another Bot's move, even on this Home Computer, is not this
            // conversation's Bot.
            event(
                8,
                EventKind::ScreenControl,
                serde_json::json!({
                    "session": "other-moved",
                    "bot": other_bot,
                    "computer": computer,
                    "controller": account,
                    "action": "moved",
                }),
            ),
        ];
        let source = FakeTail::new(
            vec![Ok(EventPage {
                events,
                next: seq(8),
            })],
            seq(8),
        );
        let mut tail =
            RecordTail::from_source(source, None, chat, bot, account, Some(computer), Seq::ZERO);
        let page = tail.poll().await.unwrap();
        let changes: Vec<(bool, Option<&str>)> = page
            .events
            .iter()
            .map(|event| match event {
                TailEvent::ScreenControl {
                    controlled,
                    session,
                } => (*controlled, session.as_deref()),
                _ => panic!("unexpected tail event"),
            })
            .collect();
        assert_eq!(
            changes,
            vec![
                (true, Some("shared-session")),
                (false, Some("shared-session")),
                (false, Some("legacy-session")),
                (false, Some("moved-session")),
            ],
            "same-account shared Computer control, legacy own-Bot events, and the own Bot's move pass"
        );
    }

    #[tokio::test]
    async fn filters_to_the_chat_and_followed_runs_and_dedupes_own_events() {
        let chat = Id::new();
        let other_chat = Id::new();
        let account = Id::new();
        let other_account = Id::new();
        let run = Id::new();
        let unknown_run = Id::new();
        let question = Id::new();
        let own_command = Id::new();
        let own_message = Id::new();
        let message = Id::new();
        let events = vec![
            user_message(1, chat, message, "hello"),
            {
                let mut event = user_message(2, chat, Id::new(), "mine");
                event.command = Some(own_command);
                event
            },
            user_message(3, chat, own_message, "own message"),
            user_message(4, other_chat, Id::new(), "other chat"),
            {
                let mut event = user_message(5, chat, Id::new(), "bot echo");
                event.author = Author::Bot(Id::new());
                event
            },
            event(
                6,
                EventKind::RunQueued,
                serde_json::json!({"run": Id::new(), "chat": other_chat, "bot": Id::new()}),
            ),
            event(
                7,
                EventKind::RunQueued,
                serde_json::json!({"run": run, "chat": chat, "bot": Id::new()}),
            ),
            event(
                8,
                EventKind::ActionStarted,
                serde_json::json!({"run": run, "chat": chat, "tool": "shell"}),
            ),
            event(
                9,
                EventKind::ActionStarted,
                serde_json::json!({"run": unknown_run, "chat": chat, "tool": "shell"}),
            ),
            event(
                10,
                EventKind::RunFinished,
                serde_json::json!({"run": run, "status": "succeeded"}),
            ),
            event(
                11,
                EventKind::LabsFlagSet,
                serde_json::json!({"key": "voice_live_talker", "user": other_account}),
            ),
            event(
                12,
                EventKind::LabsFlagSet,
                serde_json::json!({"key": "voice_live_talker", "user": account}),
            ),
            event(
                13,
                EventKind::QuestionRequested,
                serde_json::json!({
                    "run": unknown_run,
                    "chat": chat,
                    "question": question,
                    "input": {"text": "Which one?", "options": ["Alpha", "Beta"], "multi": true},
                }),
            ),
        ];
        let source = FakeTail::new(
            vec![Ok(EventPage {
                events,
                next: seq(13),
            })],
            seq(13),
        );
        let mut tail = tail(Arc::clone(&source), chat, account);
        tail.mark_own_command(own_command);
        tail.mark_own_messages([own_message]);
        let page = tail.poll().await.unwrap();
        let labels: Vec<&str> = page
            .events
            .iter()
            .map(|event| match event {
                TailEvent::MessageAdded { text } => match text.as_str() {
                    "hello" => "message",
                    other => panic!("unexpected Message {other:?}"),
                },
                TailEvent::RunQueued { .. } => "queued",
                TailEvent::ActionStarted { .. } => "started",
                TailEvent::RunFinished { .. } => "finished",
                TailEvent::WaitRequested { wait, summary } => {
                    assert!(matches!(wait, Waiting::Question { multi: true, .. }));
                    assert_eq!(summary, "Which one?");
                    "wait"
                }
                TailEvent::LabsFlagSet => "labs",
                _ => panic!("unexpected tail event"),
            })
            .collect();
        assert_eq!(
            labels,
            vec!["message", "queued", "started", "finished", "labs", "wait"],
            "only this Chat, the followed Run, own-account flags, and external User Messages pass"
        );
    }
}
