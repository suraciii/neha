use std::collections::{BTreeMap, HashMap};

use neha::id::Id;
use neha::record::{ActionStatus, McpScope, RunOrigin, RunStatus, TaskState};
use neha::seq::Seq;
use neha_loop::model::{Message as LoopMessage, Role as LoopRole, ToolCall};

use neha_record::state::taint::RunTaint;
use neha_record::state::{ActionView, State};
use neha_record::store::read::{ConversationUserRunsQuery, HistorySnapshot};

use super::*;
use crate::run::journal::McpCatalog;

/// Prefix marking the deterministic handoff note from a failed prior Run.
///
/// Framed explicitly as an automated, conditional data note so the Model uses
/// it only when the User's latest Message asks to continue or retry the failed
/// task, and ignores it completely when the User has moved to a new request.
pub const INTERRUPTED_HANDOFF_PREFIX: &str = "[Automated note (not from the User) — context from the previous interrupted run that failed; reference ONLY if the User's latest message asks to continue or retry that task, otherwise ignore it completely and answer only the User's latest message:";

/// Inline factual closing marker annotated onto historical User Messages whose
/// Run was manually stopped (`Cancelled`) by the User before finishing.
pub const STOPPED_RUN_MESSAGE_NOTE: &str =
    "[Automated note: the User stopped the run for this message before it finished.]";

/// Maximum characters emitted for one failed-Run handoff note.
pub(super) const MAX_INTERRUPTED_HANDOFF_CHARS: usize = 1_800;

/// The character ceiling of the compact handoff for a zero-action
/// `truncated` or `empty_reply` failed Run.
pub(super) const MAX_COMPACT_HANDOFF_CHARS: usize = 400;

/// Maximum recorded tool actions listed in one failed-Run handoff note.
pub(super) const MAX_INTERRUPTED_HANDOFF_ACTIONS: usize = 12;

/// Deterministic annotations derived from prior terminal User Runs in the same
/// Conversation/Thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InterruptedRunContext {
    /// Sequence numbers of earlier User Messages whose latest terminal Run was
    /// manually stopped (`Cancelled`) by the User before finishing.
    pub stopped_message_seqs: Vec<Seq>,
    /// Optional conditional handoff note from an immediately preceding `Failed`
    /// Run, paired with that Run's sequence number so post-compaction runs drop
    /// it once absorbed by a compaction summary. Never emitted for `Cancelled`
    /// Runs.
    pub failed_handoff: Option<(Seq, String)>,
}

/// Loads deterministic context from prior terminal User Runs in the same
/// Conversation/Thread:
/// - Earlier User Messages (and any steered or Question-answer follow-ups)
///   whose Run was manually stopped (`Cancelled`) are recorded in
///   `stopped_message_seqs` so those old Messages carry a factual closing note
///   in place instead of injecting stale work onto the new turn.
/// - Only when the current Run is a `User` Run and the immediately preceding
///   terminal User Run in the Conversation/Thread belongs to the same acting
///   User and ended as `Failed` does `failed_handoff` carry a bounded,
///   conditional recovery note for follow-up retries (such as "continue").
pub async fn load_interrupted_context(
    store: &dyn neha_record::store::RecordBackend,
    snapshot: &HistorySnapshot,
    ignore_run: Option<Id>,
) -> InterruptedRunContext {
    load_interrupted_context_inner(store, snapshot, ignore_run, true).await
}

/// Loads only the stopped Message cursors for one compaction span, without
/// the failed-Run handoff's extra snapshot read.
pub async fn load_stopped_message_seqs(
    store: &dyn neha_record::store::RecordBackend,
    snapshot: &HistorySnapshot,
    ignore_run: Option<Id>,
) -> Vec<Seq> {
    load_interrupted_context_inner(store, snapshot, ignore_run, false)
        .await
        .stopped_message_seqs
}

async fn load_interrupted_context_inner(
    store: &dyn neha_record::store::RecordBackend,
    snapshot: &HistorySnapshot,
    ignore_run: Option<Id>,
    include_failed_handoff: bool,
) -> InterruptedRunContext {
    let Some(current_run) = snapshot.run(snapshot.run) else {
        return InterruptedRunContext::default();
    };
    if current_run.subagent.is_some() {
        return InterruptedRunContext::default();
    }
    let thread = current_run.thread_id.or_else(|| {
        snapshot
            .message(current_run.message)
            .and_then(|message| message.thread_id)
    });
    // In a Group or Board, every Run belongs to one Thread; fail closed
    // rather than scanning across sibling Threads if the Thread id is missing
    // from both the Run and its anchor Message.
    if snapshot.group && thread.is_none() {
        return InterruptedRunContext::default();
    }
    let compaction_cutoff = snapshot
        .compactions
        .iter()
        .find(|view| {
            view.bot == snapshot.bot && view.thread == thread && view.up_to_seq < snapshot.cutoff
        })
        .map_or(Seq::ZERO, |view| view.up_to_seq);
    let acting = (!snapshot.group).then_some(current_run.acting);
    let Ok(batch) = store
        .reader()
        .conversation_user_runs(ConversationUserRunsQuery {
            chat: snapshot.chat,
            bot: snapshot.bot,
            thread,
            acting,
            before_seq: snapshot.cutoff,
            limit: 64,
            include_handoff_origins: true,
        })
        .await
    else {
        return InterruptedRunContext::default();
    };
    let terminal_runs: Vec<neha_record::store::read::RunSnapshot> = batch
        .runs
        .into_iter()
        .filter(|item| {
            item.run.subagent.is_none()
                && item.run.id != current_run.id
                && (snapshot.group || item.run.acting == current_run.acting)
                && !item.run.quiet
                && matches!(
                    item.run.origin,
                    RunOrigin::User
                        | RunOrigin::BoardTask
                        | RunOrigin::ProcessEvent
                        | RunOrigin::SubagentDelivery
                )
                && item.run.thread_id == thread
                && item.run.status.is_terminal()
                && item.run.usage_seq.max(item.run.seq) > compaction_cutoff
        })
        .collect();

    // Unattended wake Runs (ProcessEvent / Automation / SubagentDelivery) reuse
    // an earlier User Message as their Thread anchor; they must NOT exclude
    // that anchor from stopped-message annotation.
    let exclude_message = (current_run.origin == RunOrigin::User).then_some(current_run.message);
    let selected = select_interrupted_runs(
        terminal_runs,
        current_run.origin,
        current_run.acting,
        exclude_message,
        ignore_run,
        compaction_cutoff,
    );
    let mut stopped_message_ids = selected.stopped_message_ids;
    if !selected.stopped_runs.is_empty() {
        let stopped_run_ids: Vec<Id> = selected
            .stopped_runs
            .iter()
            .map(|&(run_id, _, _)| run_id)
            .collect();
        let min_seq = selected
            .stopped_runs
            .iter()
            .map(|&(_, run_seq, _)| run_seq)
            .min()
            .unwrap_or(Seq::ZERO);
        if let Ok(input_messages) = store
            .reader()
            .run_input_messages(stopped_run_ids, min_seq, snapshot.cutoff)
            .await
        {
            for &(run_id, _, stopped_order) in &selected.stopped_runs {
                if let Some(messages) = input_messages.get(&run_id) {
                    for &msg_id in messages {
                        if exclude_message == Some(msg_id) {
                            continue;
                        }
                        let superseded = selected.latest_by_message.get(&msg_id).is_some_and(
                            |&(order, _, status)| {
                                status != RunStatus::Cancelled && order >= stopped_order
                            },
                        );
                        if !superseded {
                            stopped_message_ids.push(msg_id);
                        }
                    }
                }
            }
        }
    }
    let mut stopped_message_seqs: Vec<Seq> = stopped_message_ids
        .into_iter()
        .filter_map(|msg_id| {
            snapshot
                .message(msg_id)
                .filter(|message| message.seq > compaction_cutoff)
                .map(|message| message.seq)
        })
        .collect();
    stopped_message_seqs.sort();
    stopped_message_seqs.dedup();

    // Only an immediately preceding Failed Run produces a conditional recovery
    // handoff; a User-stopped (Cancelled) Run never injects stale failed-run
    // actions onto the next Message.
    let mut failed_handoff = None;
    if include_failed_handoff && let Some(previous) = selected.previous_failed {
        let delivered = delivered_by_run(snapshot, previous.run.id);
        if let Some(handoff) = failed_run_handoff(&previous, &delivered) {
            failed_handoff = Some((previous.run.seq, handoff));
        }
    }

    InterruptedRunContext {
        stopped_message_seqs,
        failed_handoff,
    }
}

pub(super) struct SelectedInterruptedRuns {
    pub(super) stopped_message_ids: Vec<Id>,
    /// `(run_id, run.seq, order_seq)` for each terminal `Cancelled` User Run
    /// (excluding `ignore_run`) whose follow-up steers/answers should also be
    /// annotated.
    pub(super) stopped_runs: Vec<(Id, Seq, Seq)>,
    /// Latest terminal User Run `(order_seq, run_id, status)` per anchor
    /// Message ID.
    pub(super) latest_by_message: HashMap<Id, (Seq, Id, RunStatus)>,
    pub(super) previous_failed: Option<neha_record::store::read::RunSnapshot>,
}

/// Selects earlier User Messages whose latest terminal Run was manually stopped
/// (`Cancelled`), the cancelled Runs whose steer/answer Messages should also be
/// annotated, and the immediately preceding `Failed` Run (if any).
///
/// Keeps `ignore_run` and sibling participants' Runs in contention during
/// recency comparison so a newer Run prevents an older `Failed` Run from
/// resurfacing past it, then enforces the per-User security boundary and
/// excludes `ignore_run` from all outputs.
pub(super) fn select_interrupted_runs(
    terminal_runs: Vec<neha_record::store::read::RunSnapshot>,
    current_origin: RunOrigin,
    current_acting: Id,
    exclude_message: Option<Id>,
    ignore_run: Option<Id>,
    compaction_cutoff: Seq,
) -> SelectedInterruptedRuns {
    // Track the latest terminal Run per User Message so a manually stopped
    // Message gets a factual closing marker in place (never if a later Run for
    // that same Message succeeded or if it is the current User trigger).
    let mut latest_by_message: HashMap<Id, (Seq, Id, RunStatus)> = HashMap::new();
    let mut stopped_runs: Vec<(Id, Seq, Seq)> = Vec::new();
    for item in &terminal_runs {
        // Only a human User Run owns a stopped-Message anchor; an unattended
        // wake reusing the same anchor must never mark a human Message.
        if item.run.origin != RunOrigin::User {
            continue;
        }
        let order = item.run.started.unwrap_or(item.run.seq);
        latest_by_message
            .entry(item.run.message)
            .and_modify(|entry| {
                if (order, item.run.id) >= (entry.0, entry.1) {
                    *entry = (order, item.run.id, item.run.status);
                }
            })
            .or_insert((order, item.run.id, item.run.status));
        if item.run.status == RunStatus::Cancelled && ignore_run != Some(item.run.id) {
            stopped_runs.push((item.run.id, item.run.seq, order));
        }
    }
    let stopped_message_ids: Vec<Id> = latest_by_message
        .iter()
        .filter(|&(msg_id, &(_, run_id, status))| {
            exclude_message != Some(*msg_id)
                && status == RunStatus::Cancelled
                && ignore_run != Some(run_id)
        })
        .map(|(&msg_id, _)| msg_id)
        .collect();

    let previous_failed = terminal_runs
        .into_iter()
        .max_by_key(|item| (item.run.started.unwrap_or(item.run.seq), item.run.id))
        .filter(|previous| {
            current_origin == RunOrigin::User
                && previous.run.acting == current_acting
                && ignore_run != Some(previous.run.id)
                && previous.run.status == RunStatus::Failed
                && previous.run.seq > compaction_cutoff
        });

    SelectedInterruptedRuns {
        stopped_message_ids,
        stopped_runs,
        latest_by_message,
        previous_failed,
    }
}

/// Annotates historical User Messages whose Run was manually stopped by the
/// User in place, preserving `history.len()` and `history_cursors` alignment.
pub(in crate::run) fn annotate_stopped_messages(
    history: &mut [LoopMessage],
    history_cursors: &[HistoryCursor],
    has_summary: bool,
    stopped_seqs: &[Seq],
) {
    if stopped_seqs.is_empty() {
        return;
    }
    let summary_offset = usize::from(has_summary);
    for (cursor_idx, cursor) in history_cursors.iter().enumerate() {
        if !stopped_seqs.contains(&cursor.seq) {
            continue;
        }
        let Some(message) = history.get_mut(summary_offset + cursor_idx) else {
            continue;
        };
        if message.role != LoopRole::User {
            continue;
        }
        if message
            .content
            .as_deref()
            .is_some_and(|content| content.contains(STOPPED_RUN_MESSAGE_NOTE))
        {
            continue;
        }
        let content = message.content.get_or_insert_default();
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str(STOPPED_RUN_MESSAGE_NOTE);
    }
}

/// Applies stopped-message closing markers (in place on old User Messages) and
/// any conditional failed-Run handoff note onto `history`, keeping
/// `history.len()` and `history_cursors` aligned.
pub fn apply_interrupted_context(
    history: &mut [LoopMessage],
    history_cursors: &[HistoryCursor],
    memory_window: Option<HistoryMemoryWindow>,
    context: &InterruptedRunContext,
) {
    let has_summary = memory_window.is_some_and(|window| window.has_summary);
    annotate_stopped_messages(
        history,
        history_cursors,
        has_summary,
        &context.stopped_message_seqs,
    );
    if let Some((failed_seq, handoff)) = &context.failed_handoff {
        let absorbed = memory_window.is_some_and(|window| {
            window
                .summary_up_to_seq
                .is_some_and(|up_to| *failed_seq <= up_to)
        });
        if !absorbed {
            append_interrupted_handoff(history, Some(handoff.as_str()));
        }
    }
}

/// Appends a failed-Run handoff note onto the current User turn in `history`,
/// keeping `history.len()` and `history_cursors` aligned.
pub fn append_interrupted_handoff(history: &mut [LoopMessage], handoff: Option<&str>) {
    let Some(handoff) = handoff else {
        return;
    };
    if history.iter().any(|entry| {
        entry.role == LoopRole::User
            && entry
                .content
                .as_deref()
                .is_some_and(|content| content.contains(INTERRUPTED_HANDOFF_PREFIX))
    }) {
        return;
    }
    let Some(last_user) = history
        .iter_mut()
        .rev()
        .find(|entry| entry.role == LoopRole::User)
    else {
        return;
    };
    let content = last_user.content.get_or_insert_default();
    if !content.is_empty() {
        content.push_str("\n\n");
    }
    content.push_str(handoff);
}

pub(super) const TASK_CONTEXT_PREFIX: &str = "[Task context]";
pub const TASK_REMINDER_PREFIX: &str = "[Task reminder]";

/// Default number of completed Model steps without a Task state change before
/// a long Run receives a transient status reminder.
pub const TASK_REMINDER_INTERVAL_STEPS: u32 = 24;

fn task_title_part(task: &neha_record::state::TaskView) -> String {
    task.title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(|title| format!("\"{}\" ", prompt_line(title)))
        .unwrap_or_default()
}

fn task_has_title(task: &neha_record::state::TaskView) -> bool {
    task.title
        .as_deref()
        .is_some_and(|title| !title.trim().is_empty())
}

fn task_context_title_note(task: &neha_record::state::TaskView) -> String {
    let id = task.task;
    if task_has_title(task) {
        format!(
            " Refine its title via `task_set_state(task=\"{id}\", title=\"...\")` only if it is \
             truncated chat text or no longer matches the goal."
        )
    } else {
        format!(
            " This Task has no title yet; set a short outcome-based title via \
             `task_set_state(task=\"{id}\", title=\"...\")`."
        )
    }
}

/// Formats the authoritative Task posture anchor for a Run inside a Task
/// Thread (`draft`, `claimed`, `in_progress`, `blocked`, or `completed`).
///
/// Returns `None` for `ready`, `waiting`, `failed`, and `canceled` Tasks,
/// where no posture anchor applies.
#[must_use]
pub fn format_task_context(task: &neha_record::state::TaskView) -> Option<String> {
    let title_part = task_title_part(task);
    let title_note = task_context_title_note(task);
    let id = task.task;
    match task.state {
        TaskState::Draft => Some(format!(
            "{TASK_CONTEXT_PREFIX} Task {title_part}({id}) is in `draft` (not started). \
             If you begin actively working on it now (including design, research, or delegating \
             work), call `task_set_state(task=\"{id}\", state=\"in_progress\")` and continue in \
             this turn; if you are only chatting or keeping it parked for later, leave it in \
             `draft`.{title_note}"
        )),
        TaskState::Claimed | TaskState::InProgress => Some(format!(
            "{TASK_CONTEXT_PREFIX} Task {title_part}({id}) is in progress. \
             Ending this turn does not complete the Task: if you are reporting progress or \
             waiting for the next turn, reply directly and end your turn; the Task stays in \
             progress. When waiting on external state with no completion notice (CI, a merge, \
             a quota slot, etc.), call `schedule_wake`; managed background processes already \
             wake you when they finish, so do not set a duplicate wake for them. If the User \
             must decide or unblock something without a card, call \
             `task_set_state(task=\"{id}\", state=\"blocked\", reason=\"...\")`. Once delivery is \
             verified end to end, call `task_complete(task=\"{id}\")`. To park it for later, \
             call `task_set_state(task=\"{id}\", state=\"draft\")`.{title_note}"
        )),
        TaskState::Blocked => {
            let reason = task
                .state_reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .map(|reason| format!(" Reason: \"{}\".", prompt_line(reason)))
                .unwrap_or_default();
            Some(format!(
                "{TASK_CONTEXT_PREFIX} Task {title_part}({id}) is `blocked` (needs attention).{reason} \
                 If the User's latest reply resolves the blocker, continue the work; otherwise \
                 keep the Task blocked and reply concisely. Ending this turn does not complete \
                 the Task: call `task_set_state(task=\"{id}\", state=\"blocked\", reason=\"...\")` \
                 when you still need the User's decision, or call `task_complete(task=\"{id}\")` \
                only after delivery is verified.{title_note}"
            ))
        }
        TaskState::Paused => Some(format!(
            "{TASK_CONTEXT_PREFIX} Task {title_part}({id}) is `paused` because the User stopped \
             its Run. Wait for the User to continue; if the User explicitly asks to continue, \
             call `task_set_state(task=\"{id}\", state=\"in_progress\")` and continue.{title_note}"
        )),
        TaskState::Completed => Some(format!(
            "{TASK_CONTEXT_PREFIX} Task {title_part}({id}) is `completed`. If the User is only \
             thanking you or asking a brief follow-up, keep it completed and reply concisely. \
             If the User reports a regression or asks for more work, call \
             `task_set_state(task=\"{id}\", state=\"in_progress\")` to reopen it first."
        )),
        TaskState::Ready | TaskState::Waiting | TaskState::Failed | TaskState::Canceled => None,
    }
}

/// Formats a concise, one-shot runtime reminder for a long Run whose Thread
/// Task has stayed in an open state (`draft`, `claimed`, `in_progress`, or
/// `blocked`) without a state change.
#[must_use]
pub fn format_task_reminder(task: &neha_record::state::TaskView) -> Option<String> {
    let title_part = task_title_part(task);
    let id = task.task;
    let title_tail = if task_has_title(task) {
        " Refine `title` only if the goal shifted."
    } else {
        " Set a short outcome-based `title` via `task_set_state`."
    };
    let body = match task.state {
        TaskState::Draft => format!(
            "{TASK_REMINDER_PREFIX} Task {title_part}({id}) is still `draft`. If you are \
             actively working on it, call `task_set_state(task=\"{id}\", state=\"in_progress\")`; \
             otherwise continue.{title_tail}"
        ),
        TaskState::Claimed | TaskState::InProgress => format!(
            "{TASK_REMINDER_PREFIX} Task {title_part}({id}) is `in_progress`. If you need a \
             User decision without a card, call `task_set_state(task=\"{id}\", \
             state=\"blocked\", reason=\"...\")`; if deliverables are verified done, call \
             `task_complete(task=\"{id}\")`; otherwise continue.{title_tail}"
        ),
        TaskState::Blocked => format!(
            "{TASK_REMINDER_PREFIX} Task {title_part}({id}) is `blocked`. If work has resumed, \
             call `task_set_state(task=\"{id}\", state=\"in_progress\")`; if verified done, call \
             `task_complete(task=\"{id}\")`; otherwise continue.{title_tail}"
        ),
        TaskState::Paused => format!(
            "{TASK_REMINDER_PREFIX} Task {title_part}({id}) is `paused` because the User stopped \
             its Run. If the User has asked to continue, call \
             `task_set_state(task=\"{id}\", state=\"in_progress\")`; otherwise wait for the \
             User.{title_tail}"
        ),
        TaskState::Ready
        | TaskState::Waiting
        | TaskState::Completed
        | TaskState::Failed
        | TaskState::Canceled => return None,
    };
    Some(format!(
        "{body} Keep `plan` in sync: update the step state and `note` when it finishes or gets \
         blocked. This is a temporary runtime reminder for this turn only; do not save it to \
         Memory or Skills."
    ))
}

/// Pure step counter that decides when a long Run should inspect its Thread
/// Task and emit a transient [`format_task_reminder`] note.
///
/// Steps before `interval` skip storage reads altogether; a compaction marks
/// the next request so the live Task status is re-anchored once early turns
/// are summarized away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskReminderState {
    interval: u32,
    steps_since_change: u32,
    last_seen_changed_seq: Option<Seq>,
    compacted_pending: bool,
}

impl Default for TaskReminderState {
    fn default() -> Self {
        Self::new(TASK_REMINDER_INTERVAL_STEPS, None)
    }
}

impl TaskReminderState {
    /// Creates a tracker firing after `interval` steps without a Task change.
    #[must_use]
    pub const fn new(interval: u32, initial_changed_seq: Option<Seq>) -> Self {
        Self {
            interval: if interval == 0 { 1 } else { interval },
            steps_since_change: 0,
            last_seen_changed_seq: initial_changed_seq,
            compacted_pending: false,
        }
    }

    /// Records one completed Model step.
    pub fn note_step(&mut self) {
        self.steps_since_change = self.steps_since_change.saturating_add(1);
    }

    /// Requests one re-anchor on the next Model request after compaction.
    pub fn note_compacted(&mut self) {
        self.compacted_pending = true;
    }

    /// Whether the next Model request should query the Thread's live Task.
    #[must_use]
    pub const fn should_check(&self) -> bool {
        self.compacted_pending || self.steps_since_change >= self.interval
    }

    /// Evaluates the Thread's live Task and returns a reminder when due.
    pub fn evaluate(&mut self, task: Option<&neha_record::state::TaskView>) -> Option<String> {
        let was_compacted = std::mem::take(&mut self.compacted_pending);
        self.steps_since_change = 0;
        let Some(task) = task else {
            self.last_seen_changed_seq = None;
            return None;
        };
        let changed = self
            .last_seen_changed_seq
            .is_some_and(|seen| seen != task.changed_seq);
        self.last_seen_changed_seq = Some(task.changed_seq);
        if changed && !was_compacted {
            return None;
        }
        format_task_reminder(task)
    }
}

/// Loads the live Task bound to one Run or its Group/Board Thread, returning
/// `None` for 1:1 Chats, Subagents, or untracked Threads.
pub async fn load_thread_task(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    run_id: Id,
) -> Option<neha_record::state::TaskView> {
    let (chat, thread) = {
        let guard = state.read().ok()?;
        let run = guard.runs.get(&run_id)?;
        if run.subagent.is_some()
            || !neha_record::state::StateAccess::is_threaded_container(&*guard, run.chat)
        {
            return None;
        }
        (run.chat, guard.run_thread_id(run))
    };
    let reader = store.reader();
    match reader.task_for_active_run(run_id).await {
        Ok(Some(task)) => Some(task),
        Ok(None) => reader.task_for_thread(chat, thread?).await.ok().flatten(),
        Err(_) => None,
    }
}

/// Loads the authoritative `[Task context]` anchor for one main Run in a
/// threaded container (Group or Board), returning `None` for 1:1 Chats,
/// Subagents, untracked Threads, and Tasks without a posture anchor.
pub async fn load_task_context(
    store: &dyn neha_record::store::RecordBackend,
    snapshot: &HistorySnapshot,
) -> Option<String> {
    if !snapshot.group {
        return None;
    }
    let run = snapshot.run(snapshot.run)?;
    if run.subagent.is_some() {
        return None;
    }
    let reader = store.reader();
    let task = match reader.task_for_active_run(snapshot.run).await {
        Ok(Some(task)) => Some(task),
        Ok(None) => {
            let thread = run.thread_id.or_else(|| {
                snapshot
                    .message(run.message)
                    .and_then(|message| message.thread_id)
            })?;
            reader.task_for_thread(snapshot.chat, thread).await.ok()?
        }
        Err(_) => None,
    }?;
    format_task_context(&task)
}

/// Attaches one deterministic context anchor onto the trailing User turn when
/// one ends `history`, or pushes a trailing User turn so the system prompt
/// prefix and earlier history stay byte-identical for KV prefix caching.
fn append_trailing_anchor(history: &mut Vec<LoopMessage>, note: Option<&str>) {
    let Some(note) = note else {
        return;
    };
    if history.last().is_some_and(|entry| {
        entry.role == LoopRole::User
            && entry
                .content
                .as_deref()
                .is_some_and(|content| content.contains(note))
    }) {
        return;
    }
    if let Some(last) = history
        .last_mut()
        .filter(|entry| entry.role == LoopRole::User)
    {
        let content = last.content.get_or_insert_default();
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str(note);
    } else {
        history.push(LoopMessage::user(note.to_owned()));
    }
}

/// Attaches the `[Task context]` anchor onto the trailing User turn.
pub fn append_task_context(history: &mut Vec<LoopMessage>, note: Option<&str>) {
    append_trailing_anchor(history, note);
}

/// The anchor that carries a work surface's current progress into the last
/// User turn.
pub(super) const CURRENT_PROGRESS_PREFIX: &str = "[Current progress]";

/// The fixed opening of one rendered progress block, used to recognize a block
/// without mistaking a User turn that merely starts with the bare prefix.
const CURRENT_PROGRESS_BLOCK_PREFIX: &str = "[Current progress]\n- [";

/// The character ceiling of the current-progress anchor.
pub const MAX_CURRENT_PROGRESS_CHARS: usize = 1_600;

/// The most characters one entry's note keeps inside the progress anchor.
pub(super) const MAX_PROGRESS_NOTE_CHARS: usize = 80;

fn progress_note(note: &str, limit: usize) -> String {
    if note.chars().count() <= limit {
        return note.to_owned();
    }
    if limit <= 1 {
        return "…".to_owned();
    }
    let mut clipped: String = note.chars().take(limit - 1).collect();
    clipped.push('…');
    clipped
}

fn progress_lines(plan: &neha_record::state::WorkPlan, note_limit: usize) -> Vec<String> {
    plan.entries
        .iter()
        .map(|entry| {
            let mut line = format!(
                "\n- [{}] {}",
                entry.state.as_str(),
                prompt_line(&entry.title)
            );
            if note_limit > 0
                && let Some(note) = entry
                    .note
                    .as_deref()
                    .map(str::trim)
                    .filter(|note| !note.is_empty())
            {
                line.push_str(" — ");
                line.push_str(&progress_note(note, note_limit));
            }
            line
        })
        .collect()
}

/// Formats one work surface's current progress as the bounded
/// `[Current progress]` anchor, or `None` when the list is empty.
#[must_use]
pub fn format_current_progress(plan: &neha_record::state::WorkPlan) -> Option<String> {
    if plan.entries.is_empty() {
        return None;
    }
    let prefix_chars = CURRENT_PROGRESS_PREFIX.chars().count();
    let fits = |lines: &[String]| {
        prefix_chars + lines.iter().map(|line| line.chars().count()).sum::<usize>()
            <= MAX_CURRENT_PROGRESS_CHARS
    };
    let mut lines = progress_lines(plan, MAX_PROGRESS_NOTE_CHARS);
    if !fits(&lines) {
        lines = progress_lines(plan, 0);
    }
    if !fits(&lines) {
        let mut kept = Vec::new();
        let mut used = prefix_chars;
        for (index, line) in lines.iter().enumerate() {
            let remaining = lines.len() - index - 1;
            let suffix = if remaining > 0 {
                format!("\n… and {remaining} more")
            } else {
                String::new()
            };
            let line_chars = line.chars().count();
            if used + line_chars + suffix.chars().count() > MAX_CURRENT_PROGRESS_CHARS {
                let omitted = lines.len() - index;
                let suffix = format!("\n… and {omitted} more");
                if used + suffix.chars().count() <= MAX_CURRENT_PROGRESS_CHARS {
                    kept.push(suffix);
                }
                break;
            }
            kept.push(line.clone());
            used += line_chars;
        }
        lines = kept;
    }
    let mut out = String::from(CURRENT_PROGRESS_PREFIX);
    for line in lines {
        out.push_str(&line);
    }
    Some(out)
}

/// Loads the bounded current-progress anchor of one main Run's work surface.
///
/// A Group or Board Thread reads its persisted Thread plan; a 1:1 Chat reads
/// the Hot Chat view. Subagents, missing surfaces, and empty plans inject
/// nothing.
pub async fn load_current_progress(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    snapshot: &HistorySnapshot,
) -> Option<String> {
    let run = snapshot.run(snapshot.run)?;
    if run.subagent.is_some() {
        return None;
    }
    let thread = snapshot.group.then(|| {
        run.thread_id
            .or_else(|| {
                snapshot
                    .message(run.message)
                    .and_then(|message| message.thread_id)
            })
            .unwrap_or(run.message)
    });
    load_current_progress_for_surface(store, state, snapshot.chat, snapshot.group, thread).await
}

/// Loads the bounded current-progress anchor for one work surface.
///
/// Shared by Run start, recovery, and mid-run compaction so all three read the
/// same surface. A Group or Board Thread reads its persisted Thread plan; a
/// 1:1 Chat reads the Hot Chat view. A missing surface or empty plan yields
/// nothing.
pub async fn load_current_progress_for_surface(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    chat: Id,
    group: bool,
    thread: Option<Id>,
) -> Option<String> {
    let plan = if group {
        let thread = thread?;
        store
            .reader()
            .thread(Some(chat), thread)
            .await
            .ok()?
            .and_then(|view| view.work_plan)?
    } else {
        state
            .read()
            .ok()?
            .chats
            .get(&chat)
            .and_then(|chat| chat.work_plan.clone())?
    };
    format_current_progress(&plan)
}

/// Attaches the `[Current progress]` anchor onto the trailing User turn.
pub fn append_current_progress(history: &mut Vec<LoopMessage>, note: Option<&str>) {
    append_trailing_anchor(history, note);
}

/// Appends the `[Current progress]` anchor onto one User message when that
/// message does not already carry it.
pub fn append_current_progress_to_message(message: &mut LoopMessage, note: &str) {
    debug_assert_eq!(message.role, LoopRole::User);
    if message
        .content
        .as_deref()
        .is_some_and(|content| content.contains(note))
    {
        return;
    }
    let content = message.content.get_or_insert_default();
    if !content.is_empty() {
        content.push_str("\n\n");
    }
    content.push_str(note);
}

/// Removes any `[Current progress]` anchor block from one User message while
/// keeping every other block in place.
///
/// Returns whether a block was removed, so a caller can drop a retained User
/// turn that held nothing else.
pub fn strip_current_progress_from_message(message: &mut LoopMessage) -> bool {
    if message.role != LoopRole::User {
        return false;
    }
    let Some(content) = message.content.as_mut() else {
        return false;
    };
    let mut removed = false;
    loop {
        let start = if content.starts_with(CURRENT_PROGRESS_BLOCK_PREFIX) {
            Some(0)
        } else {
            content
                .find(&format!("\n\n{CURRENT_PROGRESS_BLOCK_PREFIX}"))
                .map(|index| index + 2)
        };
        let Some(start) = start else {
            break;
        };
        let body = start + CURRENT_PROGRESS_PREFIX.len();
        let end = content[body..]
            .find("\n\n")
            .map_or(content.len(), |offset| body + offset);
        if start == 0 {
            let end = if end < content.len() { end + 2 } else { end };
            content.replace_range(..end, "");
        } else {
            content.replace_range(start - 2..end, "");
        }
        removed = true;
    }
    removed
}

/// Attaches the Hosted Computer availability note onto the trailing User turn
/// when one ends `history`, or pushes a trailing User turn so the system prompt
/// prefix and earlier history stay byte-identical for KV prefix caching.
///
/// `Available` appends nothing; a Subagent never receives the note because
/// the Space only classifies a main User Run's Hosted Computer.
pub fn append_hosted_computer_availability(
    history: &mut Vec<LoopMessage>,
    availability: HostedComputerAvailability,
) {
    let note = super::capabilities::hosted_computer_availability_prompt(availability);
    let note = note.trim_start();
    if note.is_empty() {
        return;
    }
    if let Some(last) = history
        .last_mut()
        .filter(|entry| entry.role == LoopRole::User)
    {
        if last
            .content
            .as_deref()
            .is_some_and(|content| content.contains(note))
        {
            return;
        }
        let content = last.content.get_or_insert_default();
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str(note);
    } else {
        history.push(LoopMessage::user(note.to_owned()));
    }
}

pub(super) const BACKGROUND_PROCESSES_PREFIX: &str =
    "[Background processes & coding sessions in this conversation]";
pub(super) const MAX_BACKGROUND_PROCESSES_EXITED: usize = 4;
pub(super) const MAX_BACKGROUND_PROCESSES_CHARS: usize = 1_500;

/// Returns whether `messages` already carry the authoritative background-processes
/// note, so mid-run compaction only re-attaches it when the compaction cut
/// stripped the prior turn that held it.
pub fn history_has_background_processes(messages: &[LoopMessage]) -> bool {
    messages.iter().any(|entry| {
        entry.role == LoopRole::User
            && entry
                .content
                .as_deref()
                .is_some_and(|content| content.contains(BACKGROUND_PROCESSES_PREFIX))
    })
}

/// Loads the authoritative conversation-scoped pointer note of running and
/// recent exited background processes (including coding-agent session anchors
/// and working directories).
///
/// Shared by Run start (`load_background_processes`) and mid-run compaction
/// (`recorder.rs::compact`) so there is one representation across the whole Run.
pub async fn load_background_processes_for_conversation(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    bot: Id,
    chat: Id,
    thread: Option<Id>,
    acting: Id,
    group: bool,
) -> Option<String> {
    // Fail closed in threaded containers so sibling Threads never share rows.
    if group && thread.is_none() {
        return None;
    }
    let owner = crate::process_events::owner_key(chat, thread, acting);
    let mut rows = store
        .background_processes_for_owner(bot, owner)
        .await
        .ok()?;
    if rows.is_empty() {
        return None;
    }
    // SQL returns rows in ascending `created_at` order; sort newest-first so
    // the exited cap keeps the most recent sessions.
    rows.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| right.session_id.cmp(&left.session_id))
    });
    let (home_computer, computer_names) = state
        .read()
        .ok()
        .map(|guard| {
            let home = guard.bots.get(&bot).map(|bot| bot.computer);
            let names: HashMap<Id, String> = guard
                .computers
                .iter()
                .map(|(id, computer)| (*id, computer.name.clone()))
                .collect();
            (home, names)
        })
        .unwrap_or_default();
    format_background_processes(&rows, home_computer, &computer_names)
}

/// Builds a bounded, conversation-scoped pointer note of running and recent
/// exited background processes (including coding-agent session anchors and
/// working directories) so Runs stay oriented across turns and compactions.
pub async fn load_background_processes(
    store: &dyn neha_record::store::RecordBackend,
    state: neha_record::state::StateRef<'_>,
    snapshot: &HistorySnapshot,
) -> Option<String> {
    let run = snapshot.run(snapshot.run)?;
    if run.subagent.is_some() {
        return None;
    }
    // Match `derived_owner_key()` verbatim: read `run.thread_id` from the
    // snapshot's Run row rather than the anchor Message (which may have been
    // removed after a ProcessEvent was queued).
    let thread = run.thread_id.or_else(|| {
        snapshot
            .message(run.message)
            .and_then(|message| message.thread_id)
    });
    load_background_processes_for_conversation(
        store,
        state,
        snapshot.bot,
        snapshot.chat,
        thread,
        snapshot.acting,
        snapshot.group,
    )
    .await
}

/// Appends the authoritative background-sessions note onto a single User
/// message when that message does not already carry one.
pub fn append_background_processes_to_message(message: &mut LoopMessage, note: &str) {
    debug_assert_eq!(message.role, LoopRole::User);
    if message
        .content
        .as_deref()
        .is_some_and(|content| content.contains(BACKGROUND_PROCESSES_PREFIX))
    {
        return;
    }
    let content = message.content.get_or_insert_default();
    if !content.is_empty() {
        content.push_str("\n\n");
    }
    content.push_str(note);
}

/// Attaches the background-sessions note onto the trailing User turn when one
/// already ends `history`, or pushes a new trailing User turn so an older
/// mid-prefix User message is never mutated (preserving KV prefix caching).
pub fn append_background_processes(history: &mut Vec<LoopMessage>, note: Option<&str>) {
    let Some(note) = note else {
        return;
    };
    if let Some(last) = history
        .last_mut()
        .filter(|entry| entry.role == LoopRole::User)
    {
        append_background_processes_to_message(last, note);
    } else {
        history.push(LoopMessage::user(note.to_owned()));
    }
}

/// Attaches the compacted-history recall hints to the last User turn in
/// `history`, keeping the System Prompt and every earlier turn byte-identical.
///
/// The hint block is Space-produced data, never a new User turn: a history
/// that ends in Tool or Assistant Messages still annotates the User Message
/// that started the Run, and a history without a User turn is left untouched.
pub fn attach_recalled_history_hints(history: &mut [LoopMessage], block: &str) {
    if block.is_empty() {
        return;
    }
    let Some(last_user) = history
        .iter_mut()
        .rev()
        .find(|entry| entry.role == LoopRole::User)
    else {
        return;
    };
    if last_user
        .content
        .as_deref()
        .is_some_and(|content| content.contains(block))
    {
        return;
    }
    let content = last_user.content.get_or_insert_default();
    if !content.is_empty() {
        content.push_str("\n\n");
    }
    content.push_str(block);
}

pub(super) fn format_background_processes(
    rows: &[neha_record::store::background::BackgroundProcessRow],
    home_computer: Option<Id>,
    computer_names: &HashMap<Id, String>,
) -> Option<String> {
    use std::collections::HashSet;

    use neha_record::store::background::BackgroundProcessStatus;

    let mut selected = Vec::new();
    let mut seen_agents: HashSet<(&str, &str)> = HashSet::new();
    let mut exited_count = 0usize;

    for row in rows {
        if row.status == BackgroundProcessStatus::Running {
            if let (Some(tool), Some(agent_session)) = (
                row.agent_tool.as_deref().filter(|s| !s.is_empty()),
                row.agent_session_id.as_deref().filter(|s| !s.is_empty()),
            ) {
                seen_agents.insert((tool, agent_session));
            }
            selected.push(row);
        }
    }
    for row in rows {
        if row.status != BackgroundProcessStatus::Exited {
            continue;
        }
        if exited_count >= MAX_BACKGROUND_PROCESSES_EXITED {
            break;
        }
        if let (Some(tool), Some(agent_session)) = (
            row.agent_tool.as_deref().filter(|s| !s.is_empty()),
            row.agent_session_id.as_deref().filter(|s| !s.is_empty()),
        ) && !seen_agents.insert((tool, agent_session))
        {
            continue;
        }
        selected.push(row);
        exited_count += 1;
    }
    if selected.is_empty() {
        return None;
    }

    let mut out = String::from(BACKGROUND_PROCESSES_PREFIX);
    for row in selected {
        let mut line = String::from("\n- ");
        match row.status {
            BackgroundProcessStatus::Running => line.push_str("running"),
            BackgroundProcessStatus::Exited => match row.exit_code {
                Some(code) => line.push_str(&format!("exited({code})")),
                None => line.push_str("exited"),
            },
        }
        line.push_str(" | session: ");
        line.push_str(&trim_inline(&row.session_id, 64));
        if home_computer != Some(row.computer_id) {
            let name = computer_names
                .get(&row.computer_id)
                .map_or_else(|| row.computer_id.to_string(), |n| trim_inline(n, 48));
            line.push_str(" | computer: ");
            line.push_str(&name);
        }
        if !row.label.trim().is_empty() {
            line.push_str(" | label: ");
            line.push_str(&trim_inline(&row.label, 64));
        }
        if let Some(tool) = row.agent_tool.as_deref().filter(|s| !s.trim().is_empty()) {
            line.push_str(" | agent: ");
            line.push_str(&trim_inline(tool, 32));
        }
        if let Some(agent_session) = row
            .agent_session_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            line.push_str(" | agent_session: ");
            line.push_str(&trim_inline(agent_session, 80));
        }
        if !row.cwd.trim().is_empty() {
            line.push_str(" | cwd: ");
            line.push_str(&trim_inline(&row.cwd, 120));
        }
        if out.len() + line.len() > MAX_BACKGROUND_PROCESSES_CHARS {
            break;
        }
        out.push_str(&line);
    }
    (out.len() > BACKGROUND_PROCESSES_PREFIX.len()).then_some(out)
}

pub(super) fn delivered_by_run(snapshot: &HistorySnapshot, run_id: Id) -> Vec<String> {
    let mut delivered = Vec::new();
    for message in &snapshot.messages {
        if message.run != Some(run_id) {
            continue;
        }
        for file in snapshot.file_views(message) {
            delivered.push(format!("File \"{}\"", trim_inline(&file.name, 80)));
        }
        if let Some(page) = crate::run::action::page_reference(message) {
            delivered.push(format!("Page {} (v{})", page.page, page.version));
        }
    }
    delivered
}

pub(super) fn format_interrupted_handoff(
    previous: &neha_record::store::read::RunSnapshot,
    delivered: &[String],
) -> String {
    let mut out = String::from(INTERRUPTED_HANDOFF_PREFIX);
    let status = match previous.run.status {
        RunStatus::Failed => match previous.run.error_code.as_deref() {
            Some(code) => format!("failed ({code})"),
            None => "failed".to_owned(),
        },
        _ => "ended".to_owned(),
    };
    out.push_str("\n- Status: ");
    out.push_str(&status);
    if let Some(error) = previous
        .run
        .error
        .as_deref()
        .filter(|error| !error.trim().is_empty())
    {
        out.push_str(" — ");
        out.push_str(&trim_inline(error, 160));
    }
    if previous.run.error_code.as_deref() == Some("interrupted") {
        out.push_str(
            "\n- Interrupted by a service restart; any trailing (unknown) action never \
             returned—inspect the current state before re-running side-effecting commands, \
             then continue directly (never NO_REPLY).",
        );
    }
    if !delivered.is_empty() {
        out.push_str("\n- Already delivered to the User: ");
        out.push_str(&delivered.join(", "));
    }
    if !previous.action_tools.is_empty() {
        let total = previous.action_tools.len();
        let start = total.saturating_sub(MAX_INTERRUPTED_HANDOFF_ACTIONS);
        out.push_str(&format!("\n- Recorded actions ({total} total"));
        if start > 0 {
            out.push_str(&format!(", showing last {}", total - start));
        }
        out.push_str("):");
        for action in &previous.action_tools[start..] {
            out.push_str("\n  - ");
            out.push_str(&action.tool);
            if let Some(path) = action.path.as_deref() {
                out.push_str(" path=\"");
                out.push_str(&trim_inline(path, 80));
                out.push('"');
            } else if let Some(intent) = action.intent.as_deref() {
                out.push_str(" \"");
                out.push_str(&trim_inline(intent, 80));
                out.push('"');
            } else if let Some(skill) = action.skill_arg.as_deref() {
                out.push_str(" skill=\"");
                out.push_str(&trim_inline(skill, 60));
                out.push('"');
            }
            out.push_str(" (");
            out.push_str(match action.status {
                ActionStatus::Succeeded => "succeeded",
                ActionStatus::Failed => "failed",
                ActionStatus::TimedOut => "timed_out",
                ActionStatus::Unknown => "unknown",
            });
            out.push(')');
        }
    }
    out.push(']');
    if out.chars().count() > MAX_INTERRUPTED_HANDOFF_CHARS {
        let mut clipped: String = out
            .chars()
            .take(MAX_INTERRUPTED_HANDOFF_CHARS - 4)
            .collect();
        clipped.push_str("...]");
        clipped
    } else {
        out
    }
}

/// Builds the conditional recovery handoff for an immediately preceding
/// failed Run, or `None` when there is nothing worth carrying across.
///
/// A Run with recorded actions or delivered artifacts keeps the full handoff.
/// A zero-action Run whose failure was `truncated` or `empty_reply` still gets
/// a compact note so a follow-up "continue" does not fail the same way; every
/// other zero-action failure stays unwrapped.
pub(super) fn failed_run_handoff(
    previous: &neha_record::store::read::RunSnapshot,
    delivered: &[String],
) -> Option<String> {
    let has_progress = !previous.action_tools.is_empty() || !delivered.is_empty();
    if has_progress {
        return Some(format_interrupted_handoff(previous, delivered));
    }
    matches!(
        previous.run.error_code.as_deref(),
        Some("truncated" | "empty_reply" | "interrupted")
    )
    .then(|| format_compact_failure_handoff(previous))
}

/// Builds the compact handoff for a zero-action failed Run whose reply was
/// truncated or empty, so a follow-up retry asks for a smaller answer instead
/// of repeating the same failure.
pub(super) fn format_compact_failure_handoff(
    previous: &neha_record::store::read::RunSnapshot,
) -> String {
    let code = previous.run.error_code.as_deref().unwrap_or("empty_reply");
    let mut out = match code {
        "truncated" => format!(
            "{INTERRUPTED_HANDOFF_PREFIX}\n- Status: failed (truncated).\n- Continue/retry: \
             answer the previous request directly, smaller or step-by-step; no oversized \
             output, never NO_REPLY.]"
        ),
        "interrupted" => format!(
            "{INTERRUPTED_HANDOFF_PREFIX}\n- Status: failed (interrupted).\n- Service restarted \
             before the previous step could be verified. Check current state if needed and \
             continue the previous request directly; never NO_REPLY.]"
        ),
        _ => format!(
            "{INTERRUPTED_HANDOFF_PREFIX}\n- Status: failed (empty_reply).\n- Previous reply \
             was empty. Answer the previous request directly, smaller or step-by-step; \
             never NO_REPLY.]"
        ),
    };
    if out.chars().count() > MAX_COMPACT_HANDOFF_CHARS {
        let mut clipped: String = out.chars().take(MAX_COMPACT_HANDOFF_CHARS - 4).collect();
        clipped.push_str("...]");
        out = clipped;
    }
    out
}

pub(super) fn trim_inline(text: &str, max_chars: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut head: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        head.push('…');
        head
    }
}

/// Placeholder replacing a personal `McpScope::User` action's arguments and
/// output when it crosses an Acting User or shared-container boundary.
pub const PRIOR_REDACTED_ACTION_NOTE: &str = "[Personal MCP action redacted: its arguments and output belong to another acting User or a shared container.]";

pub use neha_record::state::taint::PRIOR_UNKNOWN_ACTION_NOTE;
#[allow(unused_imports)]
pub(super) use neha_record::state::taint::{
    MAX_PRIOR_ACTION_ARGUMENTS_CHARS, MAX_PRIOR_ACTION_OUTPUT_CHARS, MAX_PRIOR_ACTIONS_PER_RUN,
    PRIOR_RUN_TRACE_LIMIT, trim_prior_tool_traces,
};
pub use neha_record::state::taint::{
    PriorRunToolTrace, bounded_prior_arguments, inherit_run_taint, load_post_run_tool_traces,
    load_prior_tool_traces, prior_action_result_text, prior_trace_anchor_seq, prior_trace_taint,
};

/// Returns whether one prior Action belongs to a User-scoped MCP server whose
/// arguments and output must be hidden from a cross-Acting-User replay or a
/// shared-container summary.
fn prior_action_is_personal_mcp(
    action: &ActionView,
    trace: &PriorRunToolTrace,
    snapshot: &HistorySnapshot,
    state: &State,
) -> bool {
    if !snapshot.group && trace.run.acting == snapshot.acting {
        return false;
    }
    action.server.is_some_and(|server| {
        state
            .mcp(server)
            .is_none_or(|mcp| mcp.scope == McpScope::User)
    })
}

/// Replaces a personal MCP Action's arguments and output with a neutral
/// placeholder before it enters another Acting User's prompt or a shared
/// compaction summary.
fn redacted_prior_action(action: &ActionView) -> ActionView {
    let mut redacted = action.clone();
    redacted.arguments = serde_json::json!({"_note": PRIOR_REDACTED_ACTION_NOTE});
    redacted.output = PRIOR_REDACTED_ACTION_NOTE.to_owned();
    redacted.error = Some(PRIOR_REDACTED_ACTION_NOTE.to_owned());
    redacted.shell = None;
    redacted.image = None;
    redacted
}

/// The Model-facing name of one replayed prior Action. A server tool uses the
/// name the current catalog offers, or a syntactic unavailable placeholder.
fn prior_tool_name(action: &ActionView, mcp: &McpCatalog) -> String {
    match action.server {
        Some(server) => crate::run::recovery::recorded_mcp_model_name(mcp, server, &action.tool),
        None => action.tool.clone(),
    }
}

/// Renders one prior Run's Actions as assistant tool calls and their tool
/// results, paired by the action identifier. The final Bot reply remains the
/// Message already present in the Chat history.
pub(super) fn prior_tool_trace_messages(
    trace: &PriorRunToolTrace,
    snapshot: &HistorySnapshot,
    state: &State,
    mcp: &McpCatalog,
) -> Vec<LoopMessage> {
    let mut by_step: BTreeMap<u32, Vec<&ActionView>> = BTreeMap::new();
    for action in &trace.run.actions {
        by_step.entry(action.step).or_default().push(action);
    }
    let mut messages = Vec::new();
    for actions in by_step.into_values() {
        let rendered: Vec<(&ActionView, Option<ActionView>)> = actions
            .into_iter()
            .map(|action| {
                let redacted = prior_action_is_personal_mcp(action, trace, snapshot, state)
                    .then(|| redacted_prior_action(action));
                (action, redacted)
            })
            .collect();
        let calls: Vec<ToolCall> = rendered
            .iter()
            .map(|(action, redacted)| ToolCall {
                id: action.id.to_string(),
                name: prior_tool_name(action, mcp),
                arguments: bounded_prior_arguments(redacted.as_ref().unwrap_or(action)),
            })
            .collect();
        messages.push(LoopMessage::assistant_with_calls(None, calls));
        for (action, redacted) in rendered {
            messages.push(LoopMessage::tool_result(
                action.id.to_string(),
                prior_action_result_text(redacted.as_ref().unwrap_or(action)),
            ));
        }
    }
    messages
}

fn prior_trace_target_seq_in_index(
    trace: &PriorRunToolTrace,
    snapshot: &HistorySnapshot,
    history_cursors: &[HistoryCursor],
    cursor_index: &HashMap<Seq, usize>,
) -> Option<Seq> {
    if let Some(reply) = trace.run.reply
        && let Some(message) = snapshot.message(reply)
        && cursor_index.contains_key(&message.seq)
    {
        return Some(message.seq);
    }
    if let Some(cursor) = history_cursors
        .iter()
        .find(|cursor| cursor.seq > trace.run.usage_seq)
    {
        return Some(cursor.seq);
    }
    let current = snapshot.run(snapshot.run)?;
    if current.origin != RunOrigin::User || current.input.is_some() {
        return None;
    }
    snapshot
        .message(current.message)
        .map(|message| message.seq)
        .filter(|seq| cursor_index.contains_key(seq))
}

/// Inserts prior Runs' tool traces into the visible Chat history before the
/// final reply Message (or before the next visible Message when the Run had no
/// reply). A replyless Run with no later visible Message still goes before the
/// current Run's trigger Message, never after it. The caller must run this
/// after the cursor-based annotations
/// (`apply_interrupted_context`, `attach_window_memories`, task context) so
/// those annotations keep their original `history_cursors` alignment.
#[allow(clippy::too_many_arguments)]
pub fn insert_prior_tool_traces(
    history: &mut Vec<LoopMessage>,
    history_cursors: &[HistoryCursor],
    has_summary: bool,
    snapshot: &HistorySnapshot,
    traces: &[PriorRunToolTrace],
    state: &State,
    mcp: &McpCatalog,
) -> RunTaint {
    if traces.is_empty() || (history_cursors.is_empty() && !has_summary) {
        return RunTaint::default();
    }
    let summary_offset = usize::from(has_summary);
    let mut cursor_index = HashMap::new();
    for (index, cursor) in history_cursors.iter().enumerate() {
        cursor_index.insert(cursor.seq, index);
    }
    let mut insertions: BTreeMap<usize, Vec<(Seq, Seq, Vec<LoopMessage>)>> = BTreeMap::new();
    let mut inherited = RunTaint::default();
    for trace in traces {
        let target_seq =
            prior_trace_target_seq_in_index(trace, snapshot, history_cursors, &cursor_index);
        let target = match target_seq {
            Some(seq) => match cursor_index.get(&seq) {
                Some(index) => summary_offset + index,
                None => continue,
            },
            None => (summary_offset + history_cursors.len()).min(history.len()),
        };
        debug_assert!(
            target <= history.len(),
            "a prior trace target must be inside or at the end of history"
        );
        let messages = prior_tool_trace_messages(trace, snapshot, state, mcp);
        if messages.is_empty() {
            continue;
        }
        let trace_taint = prior_trace_taint(std::slice::from_ref(trace));
        inherited.tainted |= trace_taint.tainted;
        inherited.external |= trace_taint.external;
        insertions
            .entry(target)
            .or_default()
            .push((trace.run.usage_seq, trace.run.seq, messages));
    }
    if insertions.is_empty() {
        return RunTaint::default();
    }
    let history_len = history.len();
    let mut blocks: BTreeMap<usize, Vec<LoopMessage>> = BTreeMap::new();
    for (index, mut entries) in insertions {
        entries.sort_by_key(|(usage, seq, _)| (*usage, *seq));
        let mut block = Vec::new();
        for (_, _, messages) in entries {
            block.extend(messages);
        }
        blocks.insert(index, block);
    }
    let old = std::mem::take(history);
    let extra: usize = blocks.values().map(Vec::len).sum();
    let mut new_history = Vec::with_capacity(old.len() + extra);
    for (index, message) in old.into_iter().enumerate() {
        if let Some(block) = blocks.remove(&index) {
            new_history.extend(block);
        }
        new_history.push(message);
    }
    if let Some(block) = blocks.remove(&history_len) {
        new_history.extend(block);
    }
    *history = new_history;
    inherited
}

/// Annotates the stopped Messages inside one compaction span, then inserts the
/// prior tool traces whose compaction anchor falls inside the span. Shared by
/// the foreground and background compactions so both cover the same work.
#[allow(clippy::too_many_arguments)]
pub fn attach_span_prior_traces(
    span: &mut Vec<LoopMessage>,
    history_cursors: &[HistoryCursor],
    has_summary: bool,
    snapshot: &HistorySnapshot,
    up_to_seq: Seq,
    stopped_message_seqs: &[Seq],
    traces: &[PriorRunToolTrace],
    state: &State,
    mcp: &McpCatalog,
) -> RunTaint {
    let span_cursors: Vec<_> = history_cursors
        .iter()
        .filter(|cursor| cursor.seq <= up_to_seq)
        .copied()
        .collect();
    annotate_stopped_messages(span, &span_cursors, has_summary, stopped_message_seqs);
    if traces.is_empty() {
        return RunTaint::default();
    }
    let span_traces: Vec<_> = traces
        .iter()
        .filter(|trace| prior_trace_anchor_seq(trace, snapshot) <= up_to_seq)
        .cloned()
        .collect();
    if span_traces.is_empty() {
        return RunTaint::default();
    }
    insert_prior_tool_traces(
        span,
        &span_cursors,
        has_summary,
        snapshot,
        &span_traces,
        state,
        mcp,
    )
}
