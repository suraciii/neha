use std::collections::HashMap;
use std::sync::RwLockReadGuard;

use neha::computer::Picture;
use neha::id::Id;
use neha::model::NON_VISION_PICTURE_NOTE;
use neha::record::{Author, PlanEntry, RunOrigin};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_loop::model::{Message as LoopMessage, Role as LoopRole};

use crate::error::BotError;
use crate::ports::BotBlobPort;
#[cfg(any(test, feature = "test-support"))]
use crate::run::journal::snapshot_bot_replied_since;
use crate::run::journal::{summary_message, summary_up_to_at};
use crate::run::lifecycle::PendingRun;
use neha_record::state::{FileView, RunView, State};
use neha_record::store::ProjectedStore;
use neha_record::store::read::{HistoryRequest, HistorySnapshot};

use super::*;

/// Returns what the Model reads for one Chat Message.
#[cfg(any(test, feature = "test-support"))]
pub fn model_message(
    state: &neha_record::state::ReplayState,
    message: &neha_record::state::MessageView,
    bot: Id,
    _acting: Option<Id>,
) -> LoopMessage {
    model_message_with_text(
        state.hot(),
        message,
        bot,
        state.cold().model_text(message),
        neha_record::state::StateAccess::is_threaded_container(state.hot(), message.chat),
    )
}

/// Returns what the Model reads for one Message and its snapshot File rows.
pub fn model_message_from_snapshot(
    snapshot: &HistorySnapshot,
    state: &State,
    message: &neha_record::state::MessageView,
    bot: Id,
) -> LoopMessage {
    let mut rendered = model_message_with_text(
        state,
        message,
        bot,
        snapshot_message_text(snapshot, state, message),
        snapshot.group,
    );
    append_message_time_note(&mut rendered, snapshot, state, message);
    rendered
}

/// Returns the Run view for `run_id`, preferring Hot state and falling back to
/// the cold snapshot.
fn run_view<'a>(
    snapshot: &'a HistorySnapshot,
    state: &'a State,
    run_id: Id,
) -> Option<&'a RunView> {
    state
        .runs
        .get(&run_id)
        .or_else(|| snapshot.runs.get(&run_id))
}

/// Returns the compact minute-level local time note for one immutable Message
/// timestamp, using the Run's session time zone (UTC when absent or invalid).
fn message_time_note(at: Timestamp, time_zone: Option<&str>) -> Option<String> {
    if at == Timestamp::UNIX_EPOCH {
        return None;
    }
    let (local, zone) = match time_zone {
        Some(zone) => match at.local_datetime(zone) {
            Some(local) => (local, zone),
            None => (at.local_datetime("UTC")?, "UTC"),
        },
        None => (at.local_datetime("UTC")?, "UTC"),
    };
    Some(format!(
        "[{} ({}) {}, {zone}]",
        local.date,
        short_weekday(local.weekday),
        local.time
    ))
}

/// Returns the three-letter English weekday for one full weekday name.
fn short_weekday(weekday: &str) -> &str {
    match weekday {
        "Monday" => "Mon",
        "Tuesday" => "Tue",
        "Wednesday" => "Wed",
        "Thursday" => "Thu",
        "Friday" => "Fri",
        "Saturday" => "Sat",
        "Sunday" => "Sun",
        other => other,
    }
}

/// Appends one note to a Message's content with the shared paragraph gap.
fn append_note(content: &mut Option<String>, note: &str) {
    let content = content.get_or_insert_default();
    if !content.is_empty() {
        content.push_str("\n\n");
    }
    content.push_str(note);
}

/// Appends the immutable timestamp suffix to a historical User Message.
///
/// The suffix derives only from the Message's own `at` and the Run's session
/// time zone, so replaying the same Message in a later Run yields the same
/// bytes. Bot-authored Messages carry no suffix.
fn append_message_time_note(
    message: &mut LoopMessage,
    snapshot: &HistorySnapshot,
    state: &State,
    view: &neha_record::state::MessageView,
) {
    if !matches!(view.author, Author::User(_)) {
        return;
    }
    let time_zone =
        run_view(snapshot, state, snapshot.run).and_then(|run| run.session_time_zone.as_deref());
    if let Some(note) = message_time_note(view.at, time_zone) {
        append_note(&mut message.content, &note);
    }
}

/// Whether this Message's own app state is part of the current Run's input.
///
/// The initiating Message and the steers this Run consumed carry context; an
/// earlier Run's Messages do not, even though the history still shows them.
pub(super) fn message_carries_run_context(
    snapshot: &HistorySnapshot,
    message: &neha_record::state::MessageView,
) -> bool {
    // The Message's run and runs name the targets it queued. The anchor ID
    // alone is not enough: a SubagentDelivery Run reuses its parent's original
    // Message, and that parent Run's app state must not follow the delivery.
    snapshot.consumed_messages.contains(&message.id)
        || message.run == Some(snapshot.run)
        || message.runs.contains(&snapshot.run)
}

/// Renders one Message from the SQL snapshot, adding the app context Hot state
/// holds for a Message that belongs to this Run's input.
///
/// The projection row does not carry the context (the event data is not one of
/// its columns), and the identity is checked against the Hot row's sequence so
/// a stale snapshot row never borrows another Message's state.
pub fn snapshot_message_text(
    snapshot: &HistorySnapshot,
    state: &State,
    message: &neha_record::state::MessageView,
) -> String {
    let mut text = snapshot.model_text(message);
    if !message_carries_run_context(snapshot, message) {
        return text;
    }
    if let Some((seq, entries)) = state.run_app_contexts.get(&snapshot.run)
        && *seq == message.seq
        && (message.run == Some(snapshot.run) || message.runs.contains(&snapshot.run))
    {
        text.push_str(&neha_record::state::app_context_prompt(entries));
    } else if let Some((seq, entries)) = state.run_steer_contexts.get(&(snapshot.run, message.id))
        && *seq == message.seq
    {
        text.push_str(&neha_record::state::app_context_prompt(entries));
    }

    text
}

pub(super) fn model_message_with_text(
    state: &State,
    message: &neha_record::state::MessageView,
    bot: Id,
    text: String,
    group: bool,
) -> LoopMessage {
    if group {
        return match message.author {
            Author::User(id) => LoopMessage::user(format!(
                "[User: {}]\n{}",
                state
                    .users
                    .get(&id)
                    .map_or_else(|| id.to_string(), |user| user.display_name.clone()),
                text
            )),
            Author::Bot(id) if id == bot && message.thread_id == Some(message.id) => {
                // A Group/Board Thread root authored by this same Bot (e.g. a
                // self-assigned Task created via `create_task` or `task_create`)
                // is an incoming brief, not a prior Assistant reply. Mapping it
                // here keeps history and compaction consistent, keeps every
                // conversation starting with `user`, and lets `trigger_date_note`
                // and inline vision attachments bind cleanly.
                LoopMessage::user(text)
            }
            Author::Bot(id) if id == bot => LoopMessage::assistant(text),
            Author::Bot(id) => LoopMessage::user(format!(
                "[Bot: {}]\n{}",
                state
                    .bots
                    .get(&id)
                    .map_or_else(|| id.to_string(), |bot| bot.name.clone()),
                text
            )),
        };
    }
    match message.author {
        Author::User(_) => LoopMessage::user(text),
        Author::Bot(_) => LoopMessage::assistant(text),
    }
}

/// One Chat-history entry the prompt holds, with the record cursor a
/// compaction boundary names.
///
/// The prompt is built from `messages`, whose row for one Message ID is
/// its last write across the Space. A compaction summarizes a prefix of this
/// list, so this captured cursor is the only correct `up_to_seq`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryCursor {
    pub seq: Seq,
    pub at: Timestamp,
}

/// Whether one prompt Message is a Chat-history Message rather than replayed
/// tool work. Chat history holds User and Bot turns; replayed tool calls and
/// results are Assistant-with-calls and Tool Messages.
pub(crate) fn is_chat_history_message(message: &LoopMessage) -> bool {
    match message.role {
        LoopRole::User => true,
        LoopRole::Assistant => message.tool_calls.is_empty(),
        _ => false,
    }
}

/// Prefix marking window-delta memories attached inside Chat history so new
/// `remember` writes stay cache-friendly until the next compaction.
pub(super) const WINDOW_MEMORY_PREFIX: &str = "[Memory updated during this conversation:";

/// Window baseline metadata derived from one [`HistorySnapshot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryMemoryWindow {
    /// Baseline `Seq` for system-prompt memories (`entry.seq <= cutoff_seq`
    /// stay in the system prompt; `entry.seq > cutoff_seq` attach to history).
    pub cutoff_seq: Seq,
    /// Last Message `Seq` absorbed by the active compaction summary, if any.
    /// Distinct from `cutoff_seq` (`compaction.seq`), which is the compaction
    /// event's own `Seq` used to partition memory writes.
    pub summary_up_to_seq: Option<Seq>,
    /// Whether `history_messages_from_snapshot` prepends a compaction summary
    /// message at index `0` ahead of `history_cursors`.
    pub has_summary: bool,
}

/// Returns the stable baseline `Seq` and summary offset for system-prompt
/// memories in one conversation window.
///
/// When a compaction exists for this Bot and Thread, its event `seq` is the
/// baseline (so memories written before or during that compaction's flush live
/// in the system prompt). Otherwise the first visible Message's `seq` is the
/// baseline, which remains immutable across every subsequent Run until the
/// conversation compacts.
#[must_use]
pub fn history_memory_window(
    snapshot: &HistorySnapshot,
    run_message: Option<Id>,
) -> Option<HistoryMemoryWindow> {
    let thread = run_message
        .and_then(|run_message| snapshot.message(run_message))
        .and_then(|message| message.thread_id);
    let (summary, messages) = history_parts(snapshot, thread);
    match summary {
        Some(compaction) => Some(HistoryMemoryWindow {
            cutoff_seq: compaction.seq,
            summary_up_to_seq: Some(compaction.up_to_seq),
            has_summary: true,
        }),
        None => messages.first().map(|message| HistoryMemoryWindow {
            cutoff_seq: message.seq,
            summary_up_to_seq: None,
            has_summary: false,
        }),
    }
}

/// Attaches active memories written after `memory_cutoff_seq` onto the first
/// visible `User` Message that follows each memory's `seq` in `history`.
///
/// Anchoring each memory on the first `User` turn after its creation keeps
/// both the system prompt and all earlier turns byte-identical across
/// consecutive Runs, preserving the Provider's KV prefix cache until the next
/// compaction promotes those memories into the system prompt.
#[allow(clippy::too_many_arguments)]
pub fn attach_window_memories(
    state: neha_record::state::StateRef<'_>,
    bot: Id,
    chat: Id,
    acting: Id,
    active_memories: &[neha_record::state::MemoryView],
    history_cursors: &[HistoryCursor],
    history: &mut Vec<LoopMessage>,
    has_summary: bool,
    memory_cutoff_seq: Seq,
) {
    let delta: Vec<neha_record::state::MemoryView> = active_memories
        .iter()
        .filter(|entry| entry.seq > memory_cutoff_seq)
        .cloned()
        .collect();
    if delta.is_empty() {
        return;
    }
    // Check applicability via the single authoritative filter before mutating
    // any history Message.
    let applicable = memory_prompt_for_entries(state, bot, chat, acting, &delta);
    if applicable.is_empty() {
        return;
    }
    let applicable_ids: std::collections::HashSet<Id> = applicable
        .rules
        .iter()
        .chain(applicable.notes.iter())
        .map(|entry| entry.memory)
        .collect();
    let mut delta: Vec<neha_record::state::MemoryView> = delta
        .into_iter()
        .filter(|entry| applicable_ids.contains(&entry.memory))
        .collect();
    delta.sort_by_key(|entry| entry.seq);

    // When a compaction summary leads `history`, `history_cursors[i]` maps to
    // `history[summary_offset + i]`.
    let summary_offset = usize::from(has_summary);
    let trailing_user_index = history
        .len()
        .checked_sub(1)
        .filter(|&last| last >= summary_offset && history[last].role == LoopRole::User);

    let mut buckets: std::collections::BTreeMap<
        Option<usize>,
        Vec<neha_record::state::MemoryView>,
    > = std::collections::BTreeMap::new();
    for entry in delta {
        let target = history_cursors
            .iter()
            .enumerate()
            .find_map(|(cursor_idx, cursor)| {
                let msg_idx = summary_offset + cursor_idx;
                (cursor.seq > entry.seq
                    && history
                        .get(msg_idx)
                        .is_some_and(|message| message.role == LoopRole::User))
                .then_some(msg_idx)
            })
            .or(trailing_user_index);
        buckets.entry(target).or_default().push(entry);
    }

    for (target, entries) in buckets {
        let prompt = memory_prompt_for_entries(state, bot, chat, acting, &entries);
        if prompt.is_empty() {
            continue;
        }
        let block = format!("{WINDOW_MEMORY_PREFIX}\n{}\n]", prompt.text());
        match target.and_then(|index| history.get_mut(index)) {
            Some(message) => {
                if message
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains(&block))
                {
                    continue;
                }
                let content = message.content.get_or_insert_default();
                if !content.is_empty() {
                    content.push_str("\n\n");
                }
                content.push_str(&block);
            }
            None => history.push(LoopMessage::user(block)),
        }
    }
}

/// The Chat-history entries the prompt holds, in prompt order.
///
/// It applies the same filter as `history_parts`, so the captured cursors
/// line up one-to-one with the history Messages a request reads.
pub fn history_cursors_from_snapshot(
    snapshot: &HistorySnapshot,
    run_message: Option<Id>,
) -> Vec<HistoryCursor> {
    let thread = run_message
        .and_then(|run_message| snapshot.message(run_message))
        .and_then(|message| message.thread_id);
    history_parts(snapshot, thread)
        .1
        .into_iter()
        .map(|message| HistoryCursor {
            seq: message.seq,
            at: message.at,
        })
        .collect()
}

/// The Chat Messages a request replays, and the summary that stands in for
/// the span the Chat's last compaction covers.
pub(super) fn history_parts(
    snapshot: &HistorySnapshot,
    thread: Option<Id>,
) -> (
    Option<&neha_record::state::CompactionView>,
    Vec<&neha_record::state::MessageView>,
) {
    let summary = snapshot.compactions.iter().find(|view| {
        view.bot == snapshot.bot && view.thread == thread && view.up_to_seq < snapshot.cutoff
    });
    let after = summary.map_or(Seq::ZERO, |view| view.up_to_seq);
    let user_cutoff = snapshot.user_message_cutoff();
    let messages = snapshot
        .messages
        .iter()
        .filter(|message| {
            message.chat == snapshot.chat && message.seq > after && message.seq <= snapshot.cutoff
        })
        .filter(|message| {
            user_cutoff.is_none_or(|limit| {
                message.seq <= limit || !matches!(message.author, neha::record::Author::User(_))
            })
        })
        .filter(|message| !snapshot.group || message.thread_id == thread)
        .filter(|message| neha_record::state::speaks_to_the_model(message))
        .collect();

    (summary, messages)
}

#[cfg(any(test, feature = "test-support"))]
pub(super) fn snapshot_for_test(
    state: &neha_record::state::ReplayState,
    chat: Id,
    bot: Id,
    acting: Id,
    cutoff: Seq,
    run_message: Option<Id>,
) -> HistorySnapshot {
    snapshot_for_test_with_compactions(state, Vec::new(), chat, bot, acting, cutoff, run_message)
}

#[cfg(any(test, feature = "test-support"))]
pub(super) fn snapshot_for_test_with_compactions(
    state: &neha_record::state::ReplayState,
    compactions: Vec<neha_record::state::CompactionView>,
    chat: Id,
    bot: Id,
    acting: Id,
    cutoff: Seq,
    run_message: Option<Id>,
) -> HistorySnapshot {
    let group = neha_record::state::StateAccess::is_threaded_container(state.hot(), chat);
    let thread = run_message.and_then(|run_message| {
        state
            .cold()
            .message_values()
            .into_iter()
            .find(|message| message.id == run_message)
            .and_then(|message| message.thread_id)
    });
    HistorySnapshot::from_state_with_compactions(
        HistoryRequest {
            run: Id::new(),
            chat,
            thread,
            group,
            bot,
            acting,
            after: Seq::ZERO,
            cutoff,
            run_seq: cutoff,
            subagent: None,
            message_ids: Vec::new(),
            run_ids: Vec::new(),
            include_subagent_catalog: false,
        },
        state,
        compactions,
    )
}

/// Builds the Messages one request starts with.
///
/// A Chat with a compaction boundary before the cursor sends the summary and
/// the original text after the cut; every other Chat sends its Messages whole.
#[cfg(any(test, feature = "test-support"))]
pub fn history_messages(
    state: &neha_record::state::ReplayState,
    chat: Id,
    bot: Id,
    acting: Id,
    cutoff: Seq,
) -> Vec<LoopMessage> {
    history_messages_for_run(state, chat, bot, acting, cutoff, None)
}

#[cfg(any(test, feature = "test-support"))]
pub fn history_messages_for_run(
    state: &neha_record::state::ReplayState,
    chat: Id,
    bot: Id,
    acting: Id,
    cutoff: Seq,
    run_message: Option<Id>,
) -> Vec<LoopMessage> {
    let snapshot = snapshot_for_test(state, chat, bot, acting, cutoff, run_message);
    history_messages_from_snapshot(&snapshot, state.hot(), run_message, &HashMap::new())
}

/// Returns the current date, local clock time, and timezone cue for a wake Run
/// that reuses an older anchor Message (`BoardTask`, `SubagentDelivery`, or a
/// synthetic background input), derived from the Run's enqueue time (falling
/// back to the recorded trigger Message timestamp) and the Run's recorded
/// session timezone (never wall-clock time).
///
/// The cue rides an independent trailing User turn instead of mutating the
/// historical anchor Message, so the cached history prefix stays byte-stable.
/// Ordinary User Runs take their fixed timestamp suffix from the trigger
/// Message itself; Automation Runs already carry their scheduled/current
/// timestamp and ProcessEvent Runs append their own wake turn, so both return
/// `None`.
pub(super) fn trigger_date_note(
    snapshot: &HistorySnapshot,
    state: &State,
    run_id: Id,
    trigger: &neha_record::state::MessageView,
) -> Option<String> {
    if trigger.at == Timestamp::UNIX_EPOCH {
        return None;
    }
    let run = run_view(snapshot, state, run_id)?;
    let is_wake = match run.origin {
        RunOrigin::Automation | RunOrigin::ProcessEvent => return None,
        RunOrigin::BoardTask | RunOrigin::SubagentDelivery => true,
        RunOrigin::User => run.input.is_some(),
        RunOrigin::Subagent => false,
    };
    if !is_wake {
        return None;
    }
    let queued_at = run.queued_at.filter(|at| *at != Timestamp::UNIX_EPOCH);
    let at = queued_at.unwrap_or(trigger.at);
    if let Some(tz) = run.session_time_zone.as_deref()
        && let Some(local) = at.local_datetime(tz)
    {
        return Some(format!(
            "[Current date: {} ({}) {}, timezone: {tz}]",
            local.date, local.weekday, local.time
        ));
    }
    let local = at.local_datetime("UTC")?;
    Some(format!(
        "[Current date: {} ({}) {}, timezone: UTC]",
        local.date, local.weekday, local.time
    ))
}

/// Builds history only from the rows in one projected snapshot.
///
/// `prerequisite_evidence` feeds the trigger sections a Board Task's Run
/// reads; a caller without them still renders from Hot state when it can.
pub fn history_messages_from_snapshot(
    snapshot: &HistorySnapshot,
    state: &State,
    run_message: Option<Id>,
    prerequisite_evidence: &HashMap<Id, PrerequisiteEvidence>,
) -> Vec<LoopMessage> {
    let thread = run_message
        .and_then(|run_message| snapshot.message(run_message))
        .and_then(|message| message.thread_id);
    // The chain that delivered this Run is recorded on its trigger Message;
    // reading it here keeps the loop notice out of the system prompt.
    let source_handoff = run_message
        .and_then(|run_message| snapshot.message(run_message))
        .and_then(|message| message.handoff.as_ref());
    // A process wake reads output a program produced, not a Message a person
    // wrote. Its text is a new User turn at the end of the Conversation; it is
    // never spliced into the Message that anchors the Run, which would break
    // the cached prefix and leave the turn's order confusing.
    let process_event = snapshot
        .runs
        .get(&snapshot.run)
        .is_some_and(|run| run.origin == neha::record::RunOrigin::ProcessEvent);
    let (summary, messages) = history_parts(snapshot, thread);
    let mut history = Vec::with_capacity(messages.len() + 1);
    let mut trigger_index = None;
    if let Some(summary) = summary {
        let up_to = summary_up_to_at(
            snapshot.messages.iter(),
            snapshot.chat,
            summary.thread,
            summary.up_to_seq,
        );
        history.push(summary_message(&summary.summary, summary.up_to_seq, up_to));
    }
    for message in messages {
        let index = history.len();
        let current_handoff = run_message == Some(message.id)
            && message.acting == Some(snapshot.acting)
            && message
                .handoff
                .as_ref()
                .and_then(|handoff| handoff.path.last())
                == Some(&snapshot.bot);
        if current_handoff {
            let mut rendered = LoopMessage::user(snapshot_message_text(snapshot, state, message));
            append_message_time_note(&mut rendered, snapshot, state, message);
            history.push(rendered);
        } else {
            history.push(model_message_from_snapshot(
                snapshot,
                state,
                message,
                snapshot.bot,
            ));
        }
        if run_message == Some(message.id) {
            trigger_index = Some(index);
        }
    }
    // A Run re-opened by a synthetic background input (a ready Hosted Computer)
    // appends its instruction as the final User turn instead of modifying the
    // historical anchor Message in the middle of the cached prefix.
    let synthetic_input = !process_event
        && snapshot
            .runs
            .get(&snapshot.run)
            .is_some_and(|run| run.input.is_some());
    // A wake Run that reuses an older anchor Message carries its current
    // date/time on an independent trailing User turn instead of mutating the
    // historical anchor Message. A synthetic background input already appends
    // its own trailing User turn below, so the cue rides that turn.
    let mut deferred_date_note = None;
    let mut trailing_date_note = None;
    if let Some(run_msg_id) = run_message
        && !process_event
        && let Some(trigger_msg) = snapshot.message(run_msg_id)
        && let Some(date_note) = trigger_date_note(snapshot, state, snapshot.run, trigger_msg)
    {
        if synthetic_input {
            deferred_date_note = Some(date_note);
        } else {
            trailing_date_note = Some(date_note);
        }
    }
    // The Run's trigger input rides its first User Message: the system prompt
    // stays byte-identical across consecutive Runs in one Conversation. A Run
    // without a recorded trigger Message (Automation) reads the same
    // sections as a final User turn instead.
    let run = state
        .runs
        .get(&snapshot.run)
        .or_else(|| snapshot.runs.get(&snapshot.run));
    if run_message.is_some()
        && !process_event
        && let Some(trigger) = run_trigger_prompt_for_run_view(
            state,
            run,
            prerequisite_evidence,
            source_handoff,
            snapshot.bot,
        )
    {
        match trigger_index.map(|index| &mut history[index]) {
            Some(message) if message.role == LoopRole::User => {
                let content = message.content.get_or_insert_default();
                if !content.is_empty() {
                    content.push_str("\n\n");
                }
                content.push_str(&trigger);
            }
            _ => history.push(LoopMessage::user(trigger)),
        }
    }
    if process_event
        && let Some(input) = snapshot
            .runs
            .get(&snapshot.run)
            .and_then(|run| run.input.clone())
    {
        history.push(LoopMessage::user(input));
    }
    // A Run re-opened by a background event that is not a process wake (a
    // ready Hosted Computer) carries its own instruction too. It rides as the
    // last User turn after the trigger Message, so the Model reads everything
    // the Chat said while the Run was paused instead of having its instruction
    // spliced into a cached prefix. A process wake has its own branch above,
    // and a Subagent input is read by `subagent_history_from_snapshot`, so no
    // existing Run gains a turn here.
    if !process_event
        && let Some(mut input) = snapshot
            .runs
            .get(&snapshot.run)
            .and_then(|run| run.input.clone())
    {
        if let Some(date_note) = deferred_date_note {
            if !input.is_empty() {
                input.push_str("\n\n");
            }
            input.push_str(&date_note);
        }
        history.push(LoopMessage::user(input));
    }
    if let Some(date_note) = trailing_date_note {
        history.push(LoopMessage::user(date_note));
    }

    history
}

/// The most pictures one User turn injects into its Model request.
pub const MAX_TURN_PICTURES: usize = 6;

/// The most JPEG bytes one User turn injects into its Model request.
pub const MAX_TURN_PICTURE_BYTES: usize = 3 * 1024 * 1024;

/// Whether a File's declared type is one a vision Model can read.
///
/// The bytes are checked again by the vision cache; this keeps SVG and types
/// no encoder supports out of the injection path.
pub(crate) fn is_vision_image(media_type: &str) -> bool {
    let media_type = media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    matches!(
        media_type.as_str(),
        "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif"
    )
}

/// Whether the built history has a User entry carrying a File pointer.
///
/// The execute path uses this to avoid loading the full history snapshot for
/// an ordinary text-only turn while still reaching the current-turn attachments
/// when the history may name one.
pub fn history_has_file_pointer(history: &[LoopMessage]) -> bool {
    history.iter().any(|entry| {
        entry.role == LoopRole::User
            && entry
                .content
                .as_deref()
                .is_some_and(|text| text.contains("[File "))
    })
}

/// The current User turn's Messages, including consumed Steers newer than the
/// history cutoff. Pending Steers are not in the snapshot yet; the request
/// boundary appends and attaches those.
pub(super) fn current_turn_user_messages(
    snapshot: &HistorySnapshot,
    run_message: Id,
) -> Vec<&neha_record::state::MessageView> {
    let mut messages: Vec<&neha_record::state::MessageView> = Vec::new();
    if let Some(message) = snapshot.message(run_message)
        && (matches!(message.author, Author::User(_))
            || (snapshot.group && message.thread_id == Some(message.id)))
    {
        messages.push(message);
    }
    for id in &snapshot.consumed_messages {
        if let Some(message) = snapshot.message(*id)
            && matches!(message.author, Author::User(_))
        {
            messages.push(message);
        }
    }
    messages.sort_by_key(|message| message.seq);
    messages.dedup_by_key(|message| message.id);
    messages
}

/// The actual history entries the current User turn owns.
///
/// The trigger and any consumed Messages inside the cutoff map directly to the
/// projected history. Recovery appends consumed Steers after that history, at
/// their real replay positions beside the assistant/tool turns that read them;
/// those positions are found in record order rather than by their sequence
/// cutoff. A pending Steer has no history entry until the request boundary.
pub(crate) fn current_turn_user_indices(
    snapshot: &HistorySnapshot,
    state: &State,
    run_message: Id,
    history: &[LoopMessage],
) -> Vec<(Id, usize)> {
    let thread = snapshot
        .message(run_message)
        .and_then(|message| message.thread_id);
    let (summary, messages) = history_parts(snapshot, thread);
    let offset = usize::from(summary.is_some());
    // The prompt may carry replayed tool traces between Chat Messages. Map
    // each visible Message to its actual prompt index so picture attachment
    // lands on the User turn, not on a replayed tool block.
    let actual_indices: Vec<usize> = history
        .iter()
        .enumerate()
        .skip(offset)
        .filter_map(|(index, message)| is_chat_history_message(message).then_some(index))
        .take(messages.len())
        .collect();
    if actual_indices.len() != messages.len() {
        return Vec::new();
    }
    let indices: HashMap<Id, usize> = messages
        .iter()
        .zip(actual_indices.iter())
        .map(|(message, index)| (message.id, *index))
        .collect();

    let turn = current_turn_user_messages(snapshot, run_message);
    let mut found: HashMap<Id, usize> = turn
        .into_iter()
        .filter_map(|message| indices.get(&message.id).map(|index| (message.id, *index)))
        .collect();

    // Recovery keeps the Chat prefix byte-identical, then appends each reply's
    // consumed Steers and deliveries before its assistant/tool turns. Include
    // deliveries in the match queue so identical User text cannot make a Steer
    // borrow a delivery's position.
    let base_len = actual_indices.last().map_or(offset, |index| index + 1);
    let mut expected: Vec<(Option<Id>, String)> = Vec::new();
    let mut replies: Vec<_> = state.run_replies(snapshot.run).iter().collect();
    replies.sort_by_key(|reply| reply.step);
    for reply in replies {
        for id in &reply.consumed_steers {
            if indices.contains_key(id) {
                continue;
            }
            if let Some(message) = snapshot.message(*id) {
                expected.push((Some(*id), snapshot_message_text(snapshot, state, message)));
            }
        }
        for id in &reply.consumed_deliveries {
            if let Some(run) = snapshot.run(*id) {
                expected.push((None, delivery_text(run)));
            }
        }
    }
    let mut cursor = base_len;
    for (id, text) in expected {
        let Some(replay) = history.get(cursor..) else {
            break;
        };
        let Some(relative) = replay.iter().position(|entry| {
            entry.role == LoopRole::User
                && entry
                    .content
                    .as_deref()
                    .is_some_and(|content| content == text)
        }) else {
            break;
        };
        cursor += relative + 1;
        if let Some(id) = id {
            found.insert(id, cursor - 1);
        }
    }

    current_turn_user_messages(snapshot, run_message)
        .into_iter()
        .filter_map(|message| found.get(&message.id).map(|index| (message.id, *index)))
        .collect()
}

/// Attaches the current User turn's image attachments to its history entries.
///
/// Only a Model that reads images gets pixels, and only for the latest turn:
/// earlier turns keep their `[File ...]` text pointers. Pictures are taken in
/// Message and attachment order, at most [`MAX_TURN_PICTURES`] and
/// [`MAX_TURN_PICTURE_BYTES`] in total; the rest keep their pointers. A
/// picture the store cannot produce is skipped and never fails the Run.
pub async fn attach_current_turn_pictures(
    history: &mut [LoopMessage],
    snapshot: &HistorySnapshot,
    turn: &[(Id, usize)],
    reads_images: bool,
    blobs: &dyn BotBlobPort,
) {
    if !reads_images {
        // A non-vision Model gets one note for the current turn instead of
        // pixels. No blob is read and earlier turns keep their pointers only.
        let noted = history.iter().any(|entry| {
            entry.role == LoopRole::User
                && entry
                    .content
                    .as_deref()
                    .is_some_and(|text| text.contains(NON_VISION_PICTURE_NOTE))
        });
        for (id, index) in turn {
            if noted {
                break;
            }
            let Some(message) = snapshot.message(*id) else {
                continue;
            };
            let Some(entry) = history.get_mut(*index) else {
                continue;
            };
            if entry.role != LoopRole::User
                || !snapshot
                    .file_views(message)
                    .iter()
                    .any(|file| is_vision_image(&file.media_type))
            {
                continue;
            }
            let content = entry.content.get_or_insert_default();
            if !content.is_empty() {
                content.push('\n');
            }
            content.push_str(NON_VISION_USER_TURN_NOTE);
            break;
        }
        return;
    }
    let mut budget = TurnPictureBudget::from_history(history);
    for (id, index) in turn {
        let Some(message) = snapshot.message(*id) else {
            continue;
        };
        let Some(entry) = history.get_mut(*index) else {
            continue;
        };
        if entry.role != LoopRole::User {
            continue;
        }
        if !entry.pictures.is_empty() {
            continue;
        }
        let loaded = budget.load_files(snapshot.file_views(message), blobs).await;
        entry.pictures = loaded.pictures;
        if let Some(content) = entry.content.as_mut() {
            for file in snapshot.file_views(message) {
                if is_vision_image(&file.media_type) {
                    mark_inline_picture_pointer(content, file, &loaded.attached);
                }
            }
        }
    }
}

/// The marker a File pointer carries once its picture is in the request.
pub(crate) const INLINE_IMAGE_ATTACHED_NOTE: &str = "[inline image attached]";

/// The marker a vision picture's File pointer carries when the turn's cap kept
/// it out of the request.
pub(crate) const INLINE_IMAGE_NOT_INLINED_NOTE: &str = "[not inlined]";

/// Appends the inline marker after one `[File id=...]` pointer.
///
/// The pointer line is the one `format_message_text` writes at the tail of
/// the text. Matching searches from the tail for a line starting with the
/// File's pointer prefix and scans to the line-ending `]`, so brackets inside
/// a File name stay intact and a lookalike in the User's own text is not
/// marked. A pointer that already carries either marker is left alone so a
/// repeated attach stays idempotent.
pub(crate) fn mark_inline_picture_pointer(text: &mut String, file: &FileView, attached: &[Id]) {
    let marker = if attached.contains(&file.id) {
        INLINE_IMAGE_ATTACHED_NOTE
    } else {
        INLINE_IMAGE_NOT_INLINED_NOTE
    };
    let prefix = format!("[File id={} ", file.id);
    let attached_suffix = format!(" {INLINE_IMAGE_ATTACHED_NOTE}");
    let not_inlined_suffix = format!(" {INLINE_IMAGE_NOT_INLINED_NOTE}");
    let mut search_end = text.len();
    loop {
        let Some(start) = text[..search_end].rfind(&prefix) else {
            return;
        };
        if start == 0 || text.as_bytes()[start - 1] == b'\n' {
            let line_end = text[start..]
                .find('\n')
                .map_or(text.len(), |offset| start + offset);
            let line = &text[start..line_end];
            if line.ends_with(&attached_suffix) || line.ends_with(&not_inlined_suffix) {
                return;
            }
            if !line.ends_with(']') {
                return;
            }
            text.insert_str(line_end, &format!(" {marker}"));
            return;
        }
        search_end = start;
    }
}

/// The one picture allowance shared by a trigger and every Steer in its turn.
///
/// The request history is the authoritative record of what this turn already
/// attached: rebuilding a continuation derives the same remaining allowance,
/// while a live request carries its earlier Steers in `messages`.
#[derive(Debug, Default)]
pub(crate) struct TurnPictureBudget {
    pictures: usize,
    bytes: usize,
}

/// The pictures one load attached and the Files that produced them.
#[derive(Debug, Default)]
pub(crate) struct LoadedTurnPictures {
    pub(crate) pictures: Vec<Picture>,
    pub(crate) attached: Vec<Id>,
}

impl TurnPictureBudget {
    pub(crate) fn from_history(history: &[LoopMessage]) -> Self {
        let pictures = history
            .iter()
            .filter(|entry| entry.role == LoopRole::User)
            .map(|entry| entry.pictures.len())
            .sum();
        let bytes = history
            .iter()
            .filter(|entry| entry.role == LoopRole::User)
            .flat_map(|entry| &entry.pictures)
            .map(|picture| picture.bytes.len())
            .sum();
        Self { pictures, bytes }
    }

    pub(crate) async fn load_files<'a>(
        &mut self,
        files: impl IntoIterator<Item = &'a FileView>,
        blobs: &dyn BotBlobPort,
    ) -> LoadedTurnPictures {
        let mut loaded = LoadedTurnPictures::default();
        for file in files {
            if self.pictures >= MAX_TURN_PICTURES {
                break;
            }
            if !is_vision_image(&file.media_type) {
                continue;
            }
            let Some(picture) = blobs.vision_picture(&file.sha256).await else {
                continue;
            };
            if self.bytes.saturating_add(picture.bytes.len()) > MAX_TURN_PICTURE_BYTES {
                continue;
            }
            self.bytes += picture.bytes.len();
            self.pictures += 1;
            loaded.pictures.push(picture);
            loaded.attached.push(file.id);
        }
        loaded
    }
}

/// The span a history compaction replaces, when it takes one.
pub struct CompactionSpan {
    /// The Messages the summary request reads.
    pub span: Vec<LoopMessage>,
    /// The cursor of the last Chat Message the summary covers.
    pub up_to_seq: Seq,
    /// The Group Thread the span belongs to; absent for a Chat.
    pub thread: Option<Id>,
}

/// Plans the span a history compaction summarizes.
///
/// The cut keeps the most recent Chat Messages whose estimated tokens reach
/// `retain_tokens` raw and falls on a Message boundary. A Chat whose Bot has
/// not replied since the previous summary is not compacted again, a short Chat
/// whose whole token count is still below `retain_tokens` keeps its history
/// whole, and a Chat with no span to cut keeps its history whole.
#[allow(clippy::too_many_arguments)]
pub fn compaction_span_from_snapshot(
    snapshot: &HistorySnapshot,
    state: &State,
    run_message: Option<Id>,
    bot_replied: bool,
    retain_tokens: u32,
    prior_tool_traces: &[PriorRunToolTrace],
    mcp: &crate::run::journal::McpCatalog,
) -> Option<CompactionSpan> {
    let thread = run_message
        .and_then(|run_message| snapshot.message(run_message))
        .and_then(|message| message.thread_id);
    let (summary, messages) = history_parts(snapshot, thread);
    if summary.is_some() && !bot_replied {
        return None;
    }
    let first = usize::from(summary.is_some());
    let mut projected: Vec<LoopMessage> = Vec::with_capacity(messages.len() + first);
    if let Some(summary) = summary {
        let up_to = summary_up_to_at(
            snapshot.messages.iter(),
            snapshot.chat,
            summary.thread,
            summary.up_to_seq,
        );
        projected.push(summary_message(&summary.summary, summary.up_to_seq, up_to));
    }
    projected.extend(
        messages
            .iter()
            .map(|message| model_message_from_snapshot(snapshot, state, message, snapshot.bot)),
    );

    let trace_tokens =
        prior_trace_tokens_by_message(snapshot, &messages, prior_tool_traces, state, mcp);
    let mut kept = 0u32;
    let mut cut = projected.len();
    for index in (0..projected.len()).rev() {
        kept = kept.saturating_add(neha_loop::estimate_tokens(
            std::slice::from_ref(&projected[index]),
            &[],
        ));
        if index >= first
            && let Some(tokens) = trace_tokens.get(&messages[index - first].seq)
        {
            kept = kept.saturating_add(*tokens);
        }
        cut = index;
        if kept >= retain_tokens {
            break;
        }
    }
    // Never advance a compaction cursor past `user_message_cutoff`: a queued
    // User Message excluded from this unattended Run could otherwise sit below
    // `up_to_seq` and vanish permanently from its own attended Run.
    if let Some(limit) = snapshot.user_message_cutoff() {
        while cut > first && messages[cut - first - 1].seq > limit {
            cut -= 1;
        }
    }
    // The span must cover at least one Chat Message: a cut on the summary
    // alone advances no boundary.
    if cut <= first {
        return None;
    }
    let up_to_seq = messages[cut - first - 1].seq;
    projected.truncate(cut);

    Some(CompactionSpan {
        span: projected,
        up_to_seq,
        thread,
    })
}

/// Estimates the prior tool-trace tokens that stay with each visible Chat
/// Message, attributing a trace to the Message it is inserted before.
fn prior_trace_tokens_by_message(
    snapshot: &HistorySnapshot,
    messages: &[&neha_record::state::MessageView],
    traces: &[PriorRunToolTrace],
    state: &State,
    mcp: &crate::run::journal::McpCatalog,
) -> HashMap<Seq, u32> {
    let mut by_seq: HashMap<Seq, u32> = HashMap::new();
    if traces.is_empty() || messages.is_empty() {
        return by_seq;
    }
    for trace in traces {
        let anchor = super::context::prior_trace_anchor_seq(trace, snapshot);
        let target = messages
            .iter()
            .find(|message| message.seq >= anchor)
            .map(|message| message.seq)
            .or_else(|| messages.last().map(|message| message.seq));
        let Some(seq) = target else {
            continue;
        };
        let rendered = super::context::prior_tool_trace_messages(trace, snapshot, state, mcp);
        if rendered.is_empty() {
            continue;
        }
        let tokens = neha_loop::estimate_tokens(&rendered, &[]);
        let entry = by_seq.entry(seq).or_insert(0);
        *entry = entry.saturating_add(tokens);
    }
    by_seq
}

#[cfg(any(test, feature = "test-support"))]
pub fn compaction_span(
    state: &neha_record::state::ReplayState,
    chat: Id,
    bot: Id,
    cutoff: Seq,
    run_message: Option<Id>,
    retain_tokens: u32,
) -> Option<CompactionSpan> {
    let snapshot = snapshot_for_test_with_compactions(
        state,
        state.cold_snapshot().compactions.into_values().collect(),
        chat,
        bot,
        bot,
        cutoff,
        run_message,
    );
    let thread = run_message
        .and_then(|run_message| snapshot.message(run_message))
        .and_then(|message| message.thread_id);
    let bot_replied = snapshot
        .compactions
        .iter()
        .find(|view| view.bot == snapshot.bot && view.thread == thread && view.up_to_seq < cutoff)
        .is_none_or(|prior| {
            snapshot_bot_replied_since(
                &snapshot,
                snapshot.chat,
                thread,
                crate::run::journal::compaction_reply_anchor(prior, cutoff),
                cutoff,
            )
        });
    compaction_span_from_snapshot(
        &snapshot,
        state.hot(),
        run_message,
        bot_replied,
        retain_tokens,
        &[],
        &crate::run::journal::McpCatalog::default(),
    )
}

/// Builds the private history a Subagent Run reads.
///
/// The child has no Chat history. Its earlier Runs carry the turns it already
/// worked, in record order; the current Run's input is the last User turn.
/// Failed or stopped earlier Runs keep a bounded summary of the failure and
/// plan progress (or a placeholder when neither exists) so their input and
/// progress are not lost.
#[must_use]
pub fn subagent_history_from_snapshot(
    snapshot: &HistorySnapshot,
    current: &neha_record::state::RunView,
) -> Vec<LoopMessage> {
    let mut prior: Vec<&neha_record::state::RunView> = snapshot
        .runs
        .values()
        .filter(|run| {
            run.subagent == current.subagent
                && run.chat == current.chat
                && run.bot == current.bot
                && run.acting == current.acting
                && run.seq < current.seq
        })
        .collect();
    prior.sort_by_key(|run| run.seq);
    let first_turn = prior.is_empty();
    let mut history = Vec::with_capacity(prior.len() * 2 + 1);
    for run in prior {
        if let Some(input) = &run.input {
            history.push(LoopMessage::user(input.clone()));
        }
        if let Some(result) = &run.result {
            history.push(LoopMessage::assistant(result.clone()));
        } else if run.status.is_terminal() {
            let summary = if run.error.is_some() || !run.plan.is_empty() {
                subagent_stopped_summary(run)
            } else {
                "(the earlier run ended without a final answer)".to_owned()
            };
            history.push(LoopMessage::assistant(summary));
        }
    }
    history.extend(subagent_opening_turn(snapshot, current, first_turn));
    history
}

/// The largest fallback summary a later Subagent turn reads for an earlier Run
/// that stopped without a final answer, in UTF-8 bytes.
pub(super) const SUBAGENT_FALLBACK_SUMMARY_BYTES: usize = 2 * 1024;

/// The most bytes the earlier Run's error may take in a fallback summary, so a
/// long Plan still leaves room for the reason the Run stopped.
const SUBAGENT_FALLBACK_ERROR_BYTES: usize = 512;

/// Renders one plan's progress lines, oldest entry first.
pub(super) fn plan_progress_lines(plan: &[PlanEntry]) -> String {
    let mut text = String::from("Plan progress:");
    for entry in plan {
        text.push_str("\n- [");
        text.push_str(entry.state.as_str());
        text.push_str("] ");
        text.push_str(&neha_record::state::prompt_line(&entry.title));
    }
    text
}

/// Cuts one text to a byte budget on a character boundary.
pub(super) fn clip_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Builds the bounded fallback summary for an earlier Subagent Run that ended
/// without a final answer but recorded an error or plan progress.
fn subagent_stopped_summary(run: &neha_record::state::RunView) -> String {
    let plan = if run.plan.is_empty() {
        String::new()
    } else {
        plan_progress_lines(&run.plan)
    };
    let mut summary = String::from("(the earlier run stopped before a final answer");
    if let Some(error) = run
        .error
        .as_deref()
        .map(str::trim)
        .filter(|error| !error.is_empty())
    {
        let plan_break = if plan.is_empty() { 0 } else { 1 };
        let max_error = SUBAGENT_FALLBACK_SUMMARY_BYTES
            .saturating_sub(summary.len() + ": ".len() + ")".len() + plan_break)
            .min(error.len().min(SUBAGENT_FALLBACK_ERROR_BYTES));
        let error = clip_bytes(error, max_error);
        if !error.is_empty() {
            summary.push_str(": ");
            summary.push_str(&error);
        }
    }
    summary.push(')');
    if !plan.is_empty() {
        summary.push('\n');
        let remaining = SUBAGENT_FALLBACK_SUMMARY_BYTES.saturating_sub(summary.len());
        summary.push_str(&clip_bytes(&plan, remaining));
    }
    summary
}

/// The characters of the User's own Message a Subagent's first turn quotes.
///
/// The parent's tool call carries the delegated prompt, not the words the User
/// wrote. On the first turn the child reads both, the User's words first, so it
/// answers the request the User made rather than the parent's paraphrase of it.
pub(super) const SUBAGENT_ANCHOR_CHARS: usize = 2_000;

/// Builds the Subagent's own turn: its instruction, preceded on the first turn
/// by the User's own words when the instruction does not already carry them.
///
/// The anchor and the instruction share one User Message: two User Messages in
/// a row would break the strict role alternation the Providers expect.
pub(super) fn subagent_opening_turn(
    snapshot: &HistorySnapshot,
    current: &neha_record::state::RunView,
    first_turn: bool,
) -> Option<LoopMessage> {
    let input = current.input.as_deref()?;
    if !first_turn {
        return Some(LoopMessage::user(input));
    }
    let anchor = snapshot
        .message(current.message)
        .filter(|message| matches!(message.author, Author::User(_)))
        .map(|message| message.text.trim())
        .filter(|text| !text.is_empty())
        .map(|text| text.chars().take(SUBAGENT_ANCHOR_CHARS).collect::<String>());
    Some(match anchor {
        Some(anchor) if input.trim().is_empty() => LoopMessage::user(anchor),
        Some(anchor) if !contains_collapsed(input, &anchor) => {
            LoopMessage::user(format!("{anchor}\n\n{input}"))
        }
        _ => LoopMessage::user(input),
    })
}

/// Whether `haystack` already carries `needle`, compared with every run of
/// whitespace folded into one space.
///
/// A parent's delegated prompt often repeats the User's Message verbatim, with
/// different line breaks; folding whitespace keeps the anchor from doubling
/// text the instruction already holds.
pub(super) fn contains_collapsed(haystack: &str, needle: &str) -> bool {
    collapsed_whitespace(haystack).contains(&collapsed_whitespace(needle))
}

/// Folds every run of whitespace into a single space and trims both ends.
pub(super) fn collapsed_whitespace(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !folded.is_empty() {
            folded.push(' ');
        }
        folded.push_str(word);
    }
    folded
}

/// Loads one history snapshot and returns the unchanged Hot Run under the same
/// read guard. No State lock is held while SQL is in flight.
pub async fn load_history_snapshot<'a>(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'a>,
    run_id: Id,
) -> Result<(HistorySnapshot, RwLockReadGuard<'a, State>), BotError> {
    for _ in 0..4 {
        let (request, expected_run, expected_replies) = {
            let state = state.read().map_err(|_| BotError::internal("state lock"))?;
            let expected_run = state
                .runs
                .get(&run_id)
                .cloned()
                .ok_or_else(|| BotError::internal("the Run is gone"))?;
            let request = HistoryRequest::for_run(&expected_run, &state);
            let expected_replies = state.run_replies(run_id).to_vec();
            (request, expected_run, expected_replies)
        };
        let snapshot = store
            .record()
            .reader()
            .history_snapshot(request)
            .await
            .map_err(|error| BotError::internal(format!("history snapshot: {error}")))?;
        let state = state.read().map_err(|_| BotError::internal("state lock"))?;
        if state.runs.get(&run_id) == Some(&expected_run)
            && state.run_replies(run_id) == expected_replies.as_slice()
        {
            return Ok((snapshot, state));
        }
    }
    Err(BotError::internal(
        "the Run changed while its history was read",
    ))
}

/// Builds one request's history without reading State history or SQL.
pub fn build_history_from_snapshot(
    snapshot: &HistorySnapshot,
    state: &State,
    pending: &PendingRun,
    prerequisite_evidence: &HashMap<Id, PrerequisiteEvidence>,
) -> Vec<LoopMessage> {
    // A Subagent has no Chat history of its own: its earlier Runs carry the
    // continuation, and the new input is the last User turn.
    if pending.subagent.is_some() {
        if let Some(current) = snapshot.run(pending.run) {
            return subagent_history_from_snapshot(snapshot, current);
        }
        return pending
            .input
            .clone()
            .map(LoopMessage::user)
            .into_iter()
            .collect();
    }

    history_messages_from_snapshot(
        snapshot,
        state,
        Some(pending.message),
        prerequisite_evidence,
    )
}

#[cfg(any(test, feature = "test-support"))]
pub fn build_history(
    state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
) -> Result<Vec<LoopMessage>, BotError> {
    let state = state.read().map_err(|_| BotError::internal("state lock"))?;
    let replay = neha_record::state::ReplayState::from_snapshot(
        state.clone(),
        neha_record::state::ColdSnapshot::default(),
    );
    let request = state.runs.get(&pending.run).map_or_else(
        || HistoryRequest {
            run: pending.run,
            chat: pending.chat.id(),
            thread: None,
            group: pending.chat.is_threaded(),
            bot: pending.bot.id,
            acting: pending.acting,
            after: Seq::ZERO,
            cutoff: Seq::ZERO,
            run_seq: Seq::ZERO,
            subagent: pending.subagent,
            message_ids: Vec::new(),
            run_ids: Vec::new(),
            include_subagent_catalog: false,
        },
        |run| HistoryRequest::for_run(run, &state),
    );
    Ok(build_history_from_snapshot(
        &HistorySnapshot::from_state(request, &replay),
        &state,
        pending,
        &HashMap::new(),
    ))
}
