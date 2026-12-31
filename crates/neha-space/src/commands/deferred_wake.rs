//! Per-Conversation / Thread / Board Task one-shot deferred self-wakes
//! (`schedule_wake`).
//!
//! Unlike durable Space Automations, a deferred wake is a single-slot
//! operational timer owned by `(bot, chat, thread)`:
//! - Scheduling again overwrites the pending slot.
//! - Any new human Message, Task settlement/archive, container teardown, new
//!   Run, or explicit user cancel clears the pending wake.
//! - Consecutive automatic wakes share the 8-wake cap between human Messages.
//! - Trust and external taint are inherited fail-closed from the scheduling
//!   Run and re-checked against live container state at fire time.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{
    Author, AutomationTrigger, EventDraft, EventKind, RunOrigin, RunQueued, TaskState,
};
use neha::surface::{
    DeferredWakeCancel, DeferredWakeCancelResult, DeferredWakeItem, DeferredWakeList,
    DeferredWakeListResult,
};
use neha::time::Timestamp;
use neha_bot::run::{RunDeps, RunLog};
use neha_loop::tools::{
    MAX_WAKE_DELAY_SECS, MAX_WAKE_REASON_CHARS, MIN_WAKE_DELAY_SECS, ScheduleWakeCall,
};
use neha_record::state::{LocalTrustTier, State, StateAccess as _};
use neha_record::store::AppendRequest;
use neha_record::store::deferred_wake::{
    DeferredWakeRow, DeferredWakeStatus, MAX_DEFERRED_WAKES, thread_key,
};
use serde_json::{Value, json};

use crate::commands::plane::CommandPlane;
use crate::commands::{ApiError, ComputersEnv, Core, Outcome};

/// Deterministic command id for firing one `(bot, chat, thread, due_at)` wake.
fn fire_command(bot: Id, chat: Id, thread: Option<Id>, due_at: Timestamp) -> (Id, String) {
    let key = thread_key(thread);
    let fingerprint = format!(
        "deferred-wake:{bot}:{chat}:{key}:{}",
        due_at.as_microseconds()
    );
    let at_ms = u64::try_from(due_at.as_microseconds().max(0) / 1_000).unwrap_or(0);
    let id = Id::from_deterministic(at_ms, &[b"deferred-wake", fingerprint.as_bytes()]);
    (id, fingerprint)
}

/// Strips control characters, collapses whitespace to single spaces, and
/// enforces the character limit so `reason` can never inject fake `[neha-wake]`
/// header lines.
fn sanitize_reason(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() || cleaned.chars().count() > MAX_WAKE_REASON_CHARS {
        return None;
    }
    Some(cleaned)
}

/// Executes one Bot `schedule_wake` tool call inside the active Run.
pub(crate) async fn tool(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    call: ScheduleWakeCall,
) -> Result<Value, String> {
    let now = plane.expiry.clock().now();

    // Snapshot Run metadata and verify eligibility before awaiting SQL.
    let run_snapshot = {
        let state = plane
            .state
            .read()
            .map_err(|_| "the Space state is locked".to_owned())?;
        let Some(run) = state.runs.get(&log.run) else {
            return Err("the active Run is gone".to_owned());
        };
        if run.subagent.is_some() || run.origin == RunOrigin::Subagent {
            return Err("Subagents cannot schedule deferred wakes".to_owned());
        }
        if run.quiet {
            return Err("quiet checks cannot schedule deferred wakes".to_owned());
        }
        let threaded = state.is_threaded_container(run.chat);
        if threaded && run.thread_id.is_none() {
            return Err("schedule_wake requires an active Thread in a Group or Board".to_owned());
        }
        let tier = state.local_trust_tier(run);
        let origin_attended = tier == LocalTrustTier::OwnerWatched;
        let origin_automation_id = if tier == LocalTrustTier::OwnerSchedule {
            run.origin_automation.or(run.automation)
        } else {
            None
        };
        (
            run.chat,
            run.thread_id,
            run.thread_id.unwrap_or(run.message),
            run.external_taint == Some(true),
            origin_attended,
            origin_automation_id,
            run.allow_silent,
        )
    };
    let (
        chat,
        thread_id,
        origin_message_id,
        hot_tainted,
        origin_attended,
        origin_automation_id,
        allow_silent,
    ) = run_snapshot;

    match call {
        ScheduleWakeCall::Cancel => {
            let cancelled = plane
                .store
                .deferred_wakes()
                .cancel_pending_deferred_wakes(chat, thread_id, Some(log.bot), None, now)
                .await
                .map_err(|error| format!("could not cancel deferred wake: {error}"))?;
            if cancelled > 0 {
                plane.notify_deferred_wake_changed(chat, thread_id);
            }
            Ok(json!({
                "cancelled": cancelled > 0,
            }))
        }
        ScheduleWakeCall::Schedule {
            delay_seconds,
            reason,
        } => {
            if !(MIN_WAKE_DELAY_SECS..=MAX_WAKE_DELAY_SECS).contains(&delay_seconds) {
                return Err(format!(
                    "delay_seconds must be between {MIN_WAKE_DELAY_SECS} and {MAX_WAKE_DELAY_SECS}"
                ));
            }
            let Some(clean_reason) = sanitize_reason(&reason) else {
                return Err(format!(
                    "reason must be non-empty and at most {MAX_WAKE_REASON_CHARS} characters"
                ));
            };

            let existing = plane
                .store
                .deferred_wakes()
                .deferred_wake(log.bot, chat, thread_id)
                .await
                .map_err(|error| format!("could not read deferred wake state: {error}"))?;
            let consecutive_wakes = existing.as_ref().map_or(0, |row| row.consecutive_wakes);
            if consecutive_wakes >= MAX_DEFERRED_WAKES {
                return Err(format!(
                    "automatic wake budget reached ({consecutive_wakes} of {MAX_DEFERRED_WAKES} since the last human message); report the current status to the User and wait for their reply"
                ));
            }

            let live_tainted = neha_record::state::taint::run_external_tainted_reader(
                &plane.store.reader(),
                &plane.state,
                log.run,
            )
            .await;
            let externally_tainted = hot_tainted || live_tainted;
            let origin_automation_id = if externally_tainted {
                None
            } else {
                origin_automation_id
            };

            let due_at = Timestamp::from_microseconds(
                now.as_microseconds()
                    .saturating_add(i64::from(delay_seconds) * 1_000_000),
            )
            .ok_or_else(|| "computed wake time is out of range".to_owned())?;
            let row = DeferredWakeRow {
                bot_id: log.bot,
                chat_id: chat,
                thread_id,
                acting_user_id: log.acting,
                origin_run_id: log.run,
                origin_message_id,
                origin_automation_id,
                origin_attended,
                externally_tainted,
                reason: clean_reason.clone(),
                due_at: Some(due_at),
                consecutive_wakes,
                status: DeferredWakeStatus::Pending,
                created_at: now,
                updated_at: now,
            };
            plane
                .store
                .deferred_wakes()
                .upsert_deferred_wake(row)
                .await
                .map_err(|error| format!("could not save deferred wake: {error}"))?;
            plane.notify_deferred_wake_changed(chat, thread_id);

            let note = if allow_silent {
                "End your turn with a brief status or NO_REPLY; you will be woken automatically."
            } else {
                "End your turn with a brief status to the User; you will be woken automatically."
            };
            Ok(json!({
                "scheduled": true,
                "due_at": due_at,
                "delay_seconds": delay_seconds,
                "reason": clean_reason,
                "consecutive_wakes": consecutive_wakes,
                "max_wakes": MAX_DEFERRED_WAKES,
                "remaining_wakes": MAX_DEFERRED_WAKES.saturating_sub(consecutive_wakes),
                "note": note
            }))
        }
    }
}

/// Builds the `[neha-wake]` system prompt for a fired deferred wake Run.
fn build_wake_text(row: &DeferredWakeRow, origin_attended: bool, budget_exhausted: bool) -> String {
    let mut text = String::new();
    if let Some(thread) = row.thread_id {
        text.push_str(&format!("[neha-wake] thread={thread}\n"));
    }
    if origin_attended {
        text.push_str("[neha-wake] trust=watched\n");
    }
    text.push_str("[neha-wake] deferred\n");
    text.push_str(&format!(
        "Your scheduled follow-up wake has fired (auto-wake {} of {} since the last human message).\n",
        row.consecutive_wakes, MAX_DEFERRED_WAKES
    ));
    text.push_str(&format!("Reason: {}\n", row.reason));
    if budget_exhausted {
        text.push_str(
            "This is the final automatic wake before human input; schedule_wake is now spent. \
             Summarize the current state clearly for the User and wait for their reply.\n",
        );
    } else {
        text.push_str(
            "Check the current state and continue. If still waiting on external state, you may \
             call schedule_wake again and answer NO_REPLY. Tell the User only what they need to \
             know; answer NO_REPLY when there is nothing to say.\n",
        );
    }
    text
}

/// Validates whether one due deferred wake may still fire against live state,
/// and computes its live-verified trust and optional Board Task parent claim.
enum FireCheck {
    /// May fire with the verified trust flags and optional candidate Task
    /// binding Run id (verified against `acting_user_id` before queuing).
    Ready {
        origin_attended: bool,
        origin_automation: Option<Id>,
        candidate_task_run: Option<Id>,
    },
    /// The scheduling Run itself is still active; keep the wake pending until
    /// that Run finishes instead of cancelling it prematurely.
    Defer,
    /// Scope or permission is gone or superseded; discard the pending wake.
    Drop,
}

fn check_fire_eligibility(
    state: &State,
    row: &DeferredWakeRow,
    task: Option<&neha_record::state::TaskView>,
) -> FireCheck {
    if !state.bots.contains_key(&row.bot_id)
        || !state.can_act_in_conversation(row.chat_id, row.bot_id, row.acting_user_id)
    {
        return FireCheck::Drop;
    }
    if state
        .groups
        .get(&row.chat_id)
        .is_some_and(|group| group.archived)
        || state
            .boards
            .get(&row.chat_id)
            .is_some_and(|board| board.archived)
    {
        return FireCheck::Drop;
    }
    // If another non-subagent Run for this Bot is already active in this
    // `(chat, thread)`, the work has already resumed and this timer is stale.
    // If only the scheduling Run itself is still wrapping up, defer instead of
    // cancelling so short delays still fire once the turn completes.
    let mut origin_still_active = false;
    for run in state.runs.values() {
        if run.status.is_active()
            && run.bot == row.bot_id
            && run.chat == row.chat_id
            && run.thread_id == row.thread_id
            && run.subagent.is_none()
            && run.origin != RunOrigin::Subagent
        {
            if run.id == row.origin_run_id {
                origin_still_active = true;
            } else {
                return FireCheck::Drop;
            }
        }
    }
    if origin_still_active {
        return FireCheck::Defer;
    }

    // If this Thread lives in a Board, fire only when a matching active Task
    // exists and is currently claimed by this Bot.
    let mut candidate_task_run = None;
    if let Some(task) = task {
        if !matches!(task.state, TaskState::Claimed | TaskState::InProgress)
            || task.claimed_by != Some(row.bot_id)
        {
            return FireCheck::Drop;
        }
        candidate_task_run = task.active_run;
    } else if state.boards.contains_key(&row.chat_id) {
        return FireCheck::Drop;
    }

    // Re-verify solo ownership before carrying forward watched or schedule trust.
    let solo_owner = state.is_solo_owner_container(row.chat_id, row.acting_user_id);
    let origin_attended = row.origin_attended && solo_owner;
    let origin_automation = if !row.externally_tainted && solo_owner {
        row.origin_automation_id.filter(|work_id| {
            state.automation.get(work_id).is_some_and(|work| {
                matches!(work.trigger, AutomationTrigger::Schedule(_))
                    && work.bot == row.bot_id
                    && work.conversation == row.chat_id
                    && work.creator == row.acting_user_id
                    && work.prompt_author == Some(row.acting_user_id)
            })
        })
    } else {
        None
    };

    FireCheck::Ready {
        origin_attended,
        origin_automation,
        candidate_task_run,
    }
}

/// Computes the next deadline `automation_loop` should wake for pending
/// deferred wakes without spinning when overdue wakes are merely waiting for
/// their own still-active scheduling Run (`origin_run_id`) to finish.
pub(crate) async fn next_wake_due_at(plane: &CommandPlane, now: Timestamp) -> Option<Timestamp> {
    let earliest = plane
        .store
        .deferred_wakes()
        .earliest_deferred_wake_due_at()
        .await
        .ok()
        .flatten()?;
    if earliest > now {
        return Some(earliest);
    }
    let due = plane
        .store
        .deferred_wakes()
        .due_deferred_wakes(now)
        .await
        .ok()?;
    let has_actionable = {
        let Ok(state) = plane.state.read() else {
            return Some(earliest);
        };
        due.iter()
            .any(|row| !only_origin_run_is_active(&state, row))
    };
    if has_actionable {
        Some(earliest)
    } else {
        // Every overdue wake is deferred on its own active origin_run_id;
        // `RunFinished` on the event stream will re-evaluate immediately.
        plane
            .store
            .deferred_wakes()
            .earliest_deferred_wake_due_after(now)
            .await
            .ok()
            .flatten()
    }
}

/// Returns whether `row.origin_run_id` is currently active in `(bot, chat,
/// thread)` and no *other* non-subagent Run for this Bot is active there.
fn only_origin_run_is_active(state: &State, row: &DeferredWakeRow) -> bool {
    let mut origin_active = false;
    for run in state.runs.values() {
        if run.status.is_active()
            && run.bot == row.bot_id
            && run.chat == row.chat_id
            && run.thread_id == row.thread_id
            && run.subagent.is_none()
            && run.origin != RunOrigin::Subagent
        {
            if run.id == row.origin_run_id {
                origin_active = true;
            } else {
                return false;
            }
        }
    }
    origin_active
}

/// Fires every due deferred wake in this Space and enqueues the woken Bots.
pub(crate) async fn fire_due(plane: &Arc<CommandPlane>, deps: &RunDeps) -> Result<Vec<Id>, String> {
    let now = plane.expiry.clock().now();
    let due = plane
        .store
        .deferred_wakes()
        .due_deferred_wakes(now)
        .await
        .map_err(|error| error.to_string())?;
    let mut woken_bots = Vec::new();
    let mut deferred_error: Option<String> = None;

    for row in due {
        let Some(expected_due_at) = row.due_at else {
            continue;
        };
        let task = if let Some(thread) = row.thread_id {
            match plane
                .store
                .reader()
                .tasks_for_threads(&[(row.chat_id, thread)])
                .await
            {
                Ok(mut tasks) => tasks.pop(),
                Err(error) => {
                    tracing::warn!(
                        target: "neha::deferred_wake",
                        bot = %row.bot_id,
                        chat = %row.chat_id,
                        %error,
                        "deferring due wake because Board Task state could not be read"
                    );
                    deferred_error.get_or_insert_with(|| {
                        format!("deferred wake Board Task read failed: {error}")
                    });
                    continue;
                }
            }
        } else {
            None
        };
        let check = {
            let state = plane
                .state
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?;
            check_fire_eligibility(&state, &row, task.as_ref())
        };
        let (origin_attended, origin_automation, candidate_task_run) = match check {
            FireCheck::Ready {
                origin_attended,
                origin_automation,
                candidate_task_run,
            } => (origin_attended, origin_automation, candidate_task_run),
            FireCheck::Defer => continue,
            FireCheck::Drop => {
                let cancelled = plane
                    .store
                    .deferred_wakes()
                    .cancel_pending_deferred_wakes(
                        row.chat_id,
                        row.thread_id,
                        Some(row.bot_id),
                        None,
                        now,
                    )
                    .await
                    .unwrap_or(0);
                if cancelled > 0 {
                    plane.notify_deferred_wake_changed(row.chat_id, row.thread_id);
                }
                continue;
            }
        };

        let subagent_parent = if let Some(binding) = candidate_task_run {
            let binding_acting = {
                let hot = plane
                    .state
                    .read()
                    .ok()
                    .and_then(|state| state.runs.get(&binding).map(|run| run.acting));
                match hot {
                    Some(acting) => Some(acting),
                    None => match plane.store.reader().run_by_id(binding).await {
                        Ok(run) => run.map(|run| run.acting),
                        Err(error) => {
                            tracing::warn!(
                                target: "neha::deferred_wake",
                                bot = %row.bot_id,
                                chat = %row.chat_id,
                                %error,
                                "deferring due wake because Board Task binding Run could not be read"
                            );
                            deferred_error.get_or_insert_with(|| {
                                format!("deferred wake binding Run read failed: {error}")
                            });
                            continue;
                        }
                    },
                }
            };
            (binding_acting == Some(row.acting_user_id)).then_some(binding)
        } else {
            None
        };

        let Some(claimed) = plane
            .store
            .deferred_wakes()
            .claim_due_deferred_wake(row.bot_id, row.chat_id, row.thread_id, expected_due_at, now)
            .await
            .map_err(|error| error.to_string())?
        else {
            continue;
        };
        plane.notify_deferred_wake_changed(claimed.chat_id, claimed.thread_id);

        let budget_exhausted = claimed.consecutive_wakes >= MAX_DEFERRED_WAKES;
        let wake_text = build_wake_text(&claimed, origin_attended, budget_exhausted);
        let (command, fingerprint) = fire_command(
            claimed.bot_id,
            claimed.chat_id,
            claimed.thread_id,
            expected_due_at,
        );
        let locale = plane
            .store
            .reader()
            .last_run_locale(claimed.chat_id, claimed.acting_user_id)
            .await
            .ok()
            .flatten();
        let run_id = Id::new();
        let queued = RunQueued {
            run: run_id,
            chat: claimed.chat_id,
            bot: claimed.bot_id,
            command,
            message: claimed.origin_message_id,
            settles_command: false,
            allow_silent: true,
            origin: RunOrigin::ProcessEvent,
            automation: None,
            origin_automation,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            locale,
            subagent: None,
            subagent_title: None,
            subagent_parent,
            input: Some(wake_text),
            external_taint: Some(claimed.externally_tainted),
        };
        let payload = serde_json::to_value(queued).map_err(|error| error.to_string())?;
        let draft = EventDraft::new(EventKind::RunQueued, Author::Bot(claimed.bot_id), payload)
            .acting(claimed.acting_user_id);
        let request = AppendRequest::new(command, fingerprint, vec![draft]);
        match plane.store.append(request).await {
            Ok(appended) if !appended.existing => {
                plane.runs.enqueue_deps(deps, claimed.bot_id);
                woken_bots.push(claimed.bot_id);
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(
                    target: "neha::deferred_wake",
                    bot = %claimed.bot_id,
                    chat = %claimed.chat_id,
                    %error,
                    "failed to append RunQueued for due deferred wake"
                );
                deferred_error.get_or_insert_with(|| {
                    format!("deferred wake RunQueued append failed: {error}")
                });
                match plane
                    .store
                    .deferred_wakes()
                    .restore_claimed_deferred_wake(
                        claimed.bot_id,
                        claimed.chat_id,
                        claimed.thread_id,
                        expected_due_at,
                        now,
                    )
                    .await
                {
                    Ok(true) => {
                        plane.notify_deferred_wake_changed(claimed.chat_id, claimed.thread_id);
                    }
                    Ok(false) => {}
                    Err(rollback_error) => {
                        tracing::warn!(
                            target: "neha::deferred_wake",
                            bot = %claimed.bot_id,
                            chat = %claimed.chat_id,
                            error = %rollback_error,
                            "failed to restore claimed deferred wake after RunQueued append error"
                        );
                    }
                }
            }
        }
    }

    if let Some(error) = deferred_error {
        return Err(error);
    }

    Ok(woken_bots)
}

/// Reconciles all `Pending` deferred wakes in this Space after a broadcast
/// `RecvError::Lagged`, cleaning up any stale ghost wakes whose Bot, User,
/// Conversation, Board Task, or Run eligibility changed while events were
/// missed.
pub(crate) async fn reconcile_pending(plane: &CommandPlane) -> Result<(), String> {
    let pending = plane
        .store
        .deferred_wakes()
        .pending_deferred_wakes_all()
        .await
        .map_err(|error| error.to_string())?;
    if pending.is_empty() {
        return Ok(());
    }
    let mut thread_pairs: Vec<(Id, Id)> = pending
        .iter()
        .filter_map(|row| row.thread_id.map(|thread| (row.chat_id, thread)))
        .collect();
    thread_pairs.sort_unstable();
    thread_pairs.dedup();
    let tasks_by_thread: std::collections::HashMap<(Id, Id), neha_record::state::TaskView> =
        if thread_pairs.is_empty() {
            std::collections::HashMap::new()
        } else {
            plane
                .store
                .reader()
                .tasks_for_threads(&thread_pairs)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .map(|task| ((task.group, task.thread), task))
                .collect()
        };

    enum StaleAction {
        DeleteBot(Id),
        DeleteUser(Id),
        DeleteChat(Id),
        ResetScope(Id, Option<Id>),
        CancelScope(Id, Option<Id>, Id),
    }

    let mut actions = Vec::new();
    {
        let state = plane
            .state
            .read()
            .map_err(|_| "the Space state is locked".to_owned())?;
        for row in &pending {
            if !state.bots.contains_key(&row.bot_id) {
                actions.push(StaleAction::DeleteBot(row.bot_id));
                continue;
            }
            if !state.users.contains_key(&row.acting_user_id) {
                actions.push(StaleAction::DeleteUser(row.acting_user_id));
                continue;
            }
            let container_gone_or_archived = (!state.chats.contains_key(&row.chat_id)
                && !state.groups.contains_key(&row.chat_id)
                && !state.boards.contains_key(&row.chat_id))
                || state
                    .groups
                    .get(&row.chat_id)
                    .is_some_and(|group| group.archived)
                || state
                    .boards
                    .get(&row.chat_id)
                    .is_some_and(|board| board.archived);
            if container_gone_or_archived {
                actions.push(StaleAction::DeleteChat(row.chat_id));
                continue;
            }
            let task = row
                .thread_id
                .and_then(|thread| tasks_by_thread.get(&(row.chat_id, thread)));
            if let Some(task) = task
                && matches!(
                    task.state,
                    TaskState::Completed
                        | TaskState::Canceled
                        | TaskState::Failed
                        | TaskState::Ready
                )
            {
                actions.push(StaleAction::ResetScope(row.chat_id, row.thread_id));
                continue;
            }
            if matches!(check_fire_eligibility(&state, row, task), FireCheck::Drop) {
                actions.push(StaleAction::CancelScope(
                    row.chat_id,
                    row.thread_id,
                    row.bot_id,
                ));
            }
        }
    }

    let mut deleted_bots = std::collections::HashSet::new();
    let mut deleted_users = std::collections::HashSet::new();
    let mut deleted_chats = std::collections::HashSet::new();
    let mut reset_scopes = std::collections::HashSet::new();
    for action in actions {
        match action {
            StaleAction::DeleteBot(bot) if deleted_bots.insert(bot) => {
                delete_for_bot(plane, bot).await;
            }
            StaleAction::DeleteUser(user) if deleted_users.insert(user) => {
                delete_for_user(plane, user).await;
            }
            StaleAction::DeleteChat(chat) if deleted_chats.insert(chat) => {
                delete_for_chat(plane, chat).await;
            }
            StaleAction::ResetScope(chat, thread) if reset_scopes.insert((chat, thread)) => {
                reset_scope(plane, chat, thread).await;
            }
            StaleAction::CancelScope(chat, thread, bot) => {
                cancel_pending_scope(plane, chat, thread, Some(bot), None).await;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Resets and cancels deferred wakes for `(chat, thread)` from a command handler.
pub(crate) async fn reset_scope_core(core: &Core<'_>, chat: Id, thread: Option<Id>) {
    if let Ok(removed) = core
        .store
        .deferred_wakes()
        .reset_deferred_wakes_for_scope(chat, thread)
        .await
        && removed > 0
    {
        let _ = core.deferred_wake_changes.send((chat, thread));
    }
}

/// Resets and cancels deferred wakes for `(chat, thread)` when a human sends a
/// Message or a Task settles, notifying connected clients when anything cleared.
pub(crate) async fn reset_scope(plane: &CommandPlane, chat: Id, thread: Option<Id>) {
    if let Ok(removed) = plane
        .store
        .deferred_wakes()
        .reset_deferred_wakes_for_scope(chat, thread)
        .await
        && removed > 0
    {
        plane.notify_deferred_wake_changed(chat, thread);
    }
}

/// Cancels pending wakes in `(chat, thread)` without erasing the wake budget
/// counter (used when a non-human Run starts in the same Thread).
pub(crate) async fn cancel_pending_scope(
    plane: &CommandPlane,
    chat: Id,
    thread: Option<Id>,
    bot: Option<Id>,
    exclude_origin_run: Option<Id>,
) {
    let now = plane.expiry.clock().now();
    if let Ok(cancelled) = plane
        .store
        .deferred_wakes()
        .cancel_pending_deferred_wakes(chat, thread, bot, exclude_origin_run, now)
        .await
        && cancelled > 0
    {
        plane.notify_deferred_wake_changed(chat, thread);
    }
}

/// Deletes all deferred wakes for an archived or deleted Conversation.
pub(crate) async fn delete_for_chat(plane: &CommandPlane, chat: Id) {
    if let Ok(removed) = plane
        .store
        .deferred_wakes()
        .delete_deferred_wakes_for_chat(chat)
        .await
        && removed > 0
    {
        plane.notify_deferred_wake_changed(chat, None);
    }
}

/// Deletes all deferred wakes for a deleted Bot.
pub(crate) async fn delete_for_bot(plane: &CommandPlane, bot: Id) {
    let _ = plane
        .store
        .deferred_wakes()
        .delete_deferred_wakes_for_bot(bot)
        .await;
}

/// Deletes all deferred wakes for a removed User.
pub(crate) async fn delete_for_user(plane: &CommandPlane, user: Id) {
    let _ = plane
        .store
        .deferred_wakes()
        .delete_deferred_wakes_for_user(user)
        .await;
}

fn can_read_chat(state: &State, account: Id, chat: Id) -> bool {
    state.reads_conversation(chat, account)
}

fn can_cancel_row(state: &State, account: Id, row: &DeferredWakeRow) -> bool {
    if row.acting_user_id == account {
        return true;
    }
    if state
        .bots
        .get(&row.bot_id)
        .is_some_and(|bot| bot.owner == account)
    {
        return true;
    }
    state
        .container_role(row.chat_id, account)
        .is_some_and(|role| role.includes(neha::record::GroupRole::Manage))
}

/// Client command: lists pending deferred wakes for `(chat, thread)`.
pub(crate) async fn list(
    context: &ComputersEnv<'_>,
    account_id: Id,
    request: DeferredWakeList,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !can_read_chat(&state, account_id, request.chat) {
            return Err(ApiError::not_found("conversation not found"));
        }
    }
    let rows = context
        .core
        .store
        .deferred_wakes()
        .pending_deferred_wakes_for_scope(request.chat, request.thread)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let wakes = rows
        .into_iter()
        .filter_map(|row| {
            let due_at = row.due_at?;
            let can_cancel = can_cancel_row(&state, account_id, &row);
            Some(DeferredWakeItem {
                bot: row.bot_id,
                chat: row.chat_id,
                thread: row.thread_id,
                acting: row.acting_user_id,
                reason: row.reason,
                due_at,
                created_at: row.created_at,
                consecutive_wakes: row.consecutive_wakes,
                max_wakes: MAX_DEFERRED_WAKES,
                can_cancel,
            })
        })
        .collect();
    Outcome::read(DeferredWakeListResult { wakes })
}

/// Client command: cancels pending deferred wakes for `(chat, thread)` that
/// the caller is authorized to cancel.
pub(crate) async fn cancel(
    context: &ComputersEnv<'_>,
    account_id: Id,
    request: DeferredWakeCancel,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !can_read_chat(&state, account_id, request.chat) {
            return Err(ApiError::not_found("conversation not found"));
        }
    }
    let rows = context
        .core
        .store
        .deferred_wakes()
        .pending_deferred_wakes_for_scope(request.chat, request.thread)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let targets: Vec<Id> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut allowed = Vec::new();
        let mut saw_denied = false;
        for row in &rows {
            if request.bot.is_some_and(|bot| bot != row.bot_id) {
                continue;
            }
            if can_cancel_row(&state, account_id, row) {
                allowed.push(row.bot_id);
            } else if request.bot.is_some() {
                return Err(ApiError::forbidden(
                    "you cannot cancel another member's scheduled wake",
                ));
            } else {
                saw_denied = true;
            }
        }
        if allowed.is_empty() && saw_denied {
            return Err(ApiError::forbidden(
                "you cannot cancel another member's scheduled wake",
            ));
        }
        allowed
    };
    let now = context.core.expiry.clock().now();
    let mut cancelled = 0u64;
    for bot in targets {
        cancelled += context
            .core
            .store
            .deferred_wakes()
            .cancel_pending_deferred_wakes(request.chat, request.thread, Some(bot), None, now)
            .await
            .map_err(|error| ApiError::internal(error.to_string()))?;
    }
    if cancelled > 0 {
        let _ = context
            .core
            .deferred_wake_changes
            .send((request.chat, request.thread));
    }
    Outcome::read(DeferredWakeCancelResult { cancelled })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind, RunOrigin};
    use neha::surface::{DeferredWakeCancel, DeferredWakeList, DeferredWakeListResult};
    use neha::time::Timestamp;
    use neha_bot::run::{PromptCapabilities, PromptParts, RunLog};
    use neha_loop::tools::ScheduleWakeCall;
    use neha_record::state::AccessView;
    use neha_record::store::deferred_wake::{DeferredWakeStatus, MAX_DEFERRED_WAKES};
    use serde_json::json;

    use super::*;
    use crate::commands::fixtures::TestSpace;

    fn test_log<'a>(space: &'a TestSpace, bot: Id, acting: Id, chat: Id, run: Id) -> RunLog<'a> {
        RunLog {
            plane: space.deps().plane.as_ref(),
            deps: space.deps(),
            bot,
            acting,
            run,
            chat,
            cwd: None,
            access: AccessView::default(),
            cards: Arc::new(Mutex::new(HashMap::new())),
            card_locks: Arc::new(Mutex::new(HashMap::new())),
            attempted: Arc::new(AtomicBool::new(false)),
            parts: PromptParts {
                bot_name: "Scout".to_owned(),
                bot,
                chat,
                run,
                acting,
                skills: String::new(),
                unavailable_mcps: Vec::new(),
                prerequisite_evidence: HashMap::new(),
                capabilities: PromptCapabilities::default(),
                runtime: space.plane.bot_runtime.clone(),
            },
            history_cursors: Vec::new(),
        }
    }

    async fn setup_chat_run() -> (TestSpace, Id, Id, Id, Id, Id) {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let message = Id::new();
        let run = Id::new();
        let cmd = Id::new();
        space
            .record(
                Id::new(),
                "deferred-wake-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "/tmp/ws",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": message, "chat": chat, "text": "watch PR CI"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": cmd,
                            "message": message,
                            "origin": "user",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": cmd,
                            "message": message,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        (space, owner, bot, chat, run, message)
    }

    #[tokio::test]
    async fn schedule_overwrite_fire_budget_and_cancel_lifecycle() {
        let (space, owner, bot, chat, run, _message) = setup_chat_run().await;
        let log = test_log(&space, bot, owner, chat, run);

        // 1. Schedule and overwrite the single slot.
        let first = tool(
            &space.plane,
            &log,
            ScheduleWakeCall::Schedule {
                delay_seconds: 120,
                reason: "Wait for CI".to_owned(),
            },
        )
        .await
        .expect("first schedule_wake succeeds");
        assert_eq!(first["scheduled"], true);
        assert_eq!(first["remaining_wakes"], MAX_DEFERRED_WAKES);

        let second = tool(
            &space.plane,
            &log,
            ScheduleWakeCall::Schedule {
                delay_seconds: 180,
                reason: "Wait for PR auto-merge".to_owned(),
            },
        )
        .await
        .expect("second schedule_wake overwrites slot");
        assert_eq!(second["reason"], "Wait for PR auto-merge");

        // 2. Client list returns exactly one pending wake with can_cancel=true.
        let ctx = space.context();
        let env = ctx.computers_env();
        let listed = list(&env, owner, DeferredWakeList { chat, thread: None })
            .await
            .unwrap()
            .result;
        let list_result: DeferredWakeListResult = serde_json::from_value(listed).unwrap();
        assert_eq!(list_result.wakes.len(), 1);
        assert_eq!(list_result.wakes[0].reason, "Wait for PR auto-merge");
        assert!(list_result.wakes[0].can_cancel);

        // 2b. The scheduling Run's own RunStarted cleanup must not cancel its
        //     own wake, and fire_due defers while origin_run_id is still active.
        cancel_pending_scope(&space.plane, chat, None, Some(bot), Some(run)).await;
        let mut stored = space
            .plane
            .store
            .deferred_wakes()
            .deferred_wake(bot, chat, None)
            .await
            .unwrap()
            .expect("origin RunStarted must preserve its own wake");
        stored.due_at = Some(Timestamp::UNIX_EPOCH);
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(stored)
            .await
            .unwrap();
        let deferred = fire_due(&space.plane, space.deps()).await.unwrap();
        assert!(
            deferred.is_empty(),
            "fire_due must defer while origin_run_id is still active"
        );
        let now = space.plane.expiry.clock().now();
        assert_eq!(
            next_wake_due_at(&space.plane, now).await,
            None,
            "next_wake_due_at must not spin at <= now while overdue wake waits on origin_run_id"
        );
        assert!(
            !space
                .plane
                .store
                .deferred_wakes()
                .pending_deferred_wakes_for_scope(chat, None)
                .await
                .unwrap()
                .is_empty(),
            "deferred wake stays pending while origin_run_id finishes"
        );

        // 3. Finish the initial Run so the wake is eligible to fire.
        space
            .record(
                Id::new(),
                "finish-initial-run",
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": run, "status": "succeeded"}),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;

        assert_eq!(
            next_wake_due_at(&space.plane, now).await,
            Some(Timestamp::UNIX_EPOCH),
            "next_wake_due_at becomes immediately due once origin_run_id finishes"
        );
        let woken = fire_due(&space.plane, space.deps()).await.unwrap();
        assert_eq!(woken, vec![bot]);
        // Second fire_due is idempotent (no double-firing).
        assert!(
            fire_due(&space.plane, space.deps())
                .await
                .unwrap()
                .is_empty()
        );

        let after_fire = space
            .plane
            .store
            .deferred_wakes()
            .deferred_wake(bot, chat, None)
            .await
            .unwrap()
            .expect("fired row persists consecutive_wakes");
        assert_eq!(after_fire.status, DeferredWakeStatus::Fired);
        assert_eq!(after_fire.consecutive_wakes, 1);
        assert_eq!(after_fire.due_at, None);

        {
            let state = space.state.read().unwrap();
            let wake_run = state
                .runs
                .values()
                .find(|r| r.origin == RunOrigin::ProcessEvent)
                .expect("deferred wake must queue a ProcessEvent Run");
            let input = wake_run.input.as_deref().unwrap_or("");
            assert!(input.contains("[neha-wake] trust=watched"), "{input}");
            assert!(input.contains("[neha-wake] deferred"), "{input}");
            assert!(input.contains("Wait for PR auto-merge"), "{input}");
            assert_eq!(
                state.local_trust_tier(wake_run),
                LocalTrustTier::OwnerWatched,
                "owner-watched deferred wake must preserve OwnerWatched trust"
            );
        }

        // 4. Budget exhaustion at 8 wakes refuses the 9th schedule_wake until
        //    a human message resets the scope.
        let mut exhausted = after_fire;
        exhausted.consecutive_wakes = MAX_DEFERRED_WAKES;
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(exhausted)
            .await
            .unwrap();
        // Start a fresh active run to call `tool`.
        let run2 = Id::new();
        let cmd2 = Id::new();
        let msg2 = Id::new();
        space
            .record(
                Id::new(),
                "second-run",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run2,
                            "chat": chat,
                            "bot": bot,
                            "command": cmd2,
                            "message": msg2,
                            "origin": "process_event",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run2,
                            "chat": chat,
                            "bot": bot,
                            "command": cmd2,
                            "message": msg2,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let log2 = test_log(&space, bot, owner, chat, run2);
        let refused = tool(
            &space.plane,
            &log2,
            ScheduleWakeCall::Schedule {
                delay_seconds: 60,
                reason: "9th wake".to_owned(),
            },
        )
        .await
        .expect_err("9th wake must be refused");
        assert!(refused.contains("budget reached"), "{refused}");

        // Resetting the scope (as a human Message does) restores the budget.
        reset_scope(&space.plane, chat, None).await;
        tool(
            &space.plane,
            &log2,
            ScheduleWakeCall::Schedule {
                delay_seconds: 60,
                reason: "Fresh wake after human reply".to_owned(),
            },
        )
        .await
        .expect("wake succeeds after human reset");

        // 5. Client cancel clears the pending wake.
        let cancelled_val = cancel(
            &env,
            owner,
            DeferredWakeCancel {
                chat,
                thread: None,
                bot: None,
            },
        )
        .await
        .unwrap()
        .result;
        assert_eq!(cancelled_val["cancelled"], 1);
        assert!(
            space
                .plane
                .store
                .deferred_wakes()
                .pending_deferred_wakes_for_scope(chat, None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn subagent_cannot_schedule_deferred_wake() {
        let (space, owner, bot, chat, parent_run, message) = setup_chat_run().await;
        let sub_run = Id::new();
        let sub_cmd = Id::new();
        let sub_id = Id::new();
        space
            .record(
                Id::new(),
                "subagent-run",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": sub_run,
                            "chat": chat,
                            "bot": bot,
                            "command": sub_cmd,
                            "message": message,
                            "origin": "subagent",
                            "subagent": sub_id,
                            "subagent_title": "helper",
                            "subagent_parent": parent_run,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": sub_run,
                            "chat": chat,
                            "bot": bot,
                            "command": sub_cmd,
                            "message": message,
                            "subagent": sub_id,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let log = test_log(&space, bot, owner, chat, sub_run);
        let err = tool(
            &space.plane,
            &log,
            ScheduleWakeCall::Schedule {
                delay_seconds: 60,
                reason: "should fail".to_owned(),
            },
        )
        .await
        .expect_err("Subagent must be refused");
        assert!(err.contains("Subagent"), "{err}");
    }

    #[tokio::test]
    async fn fire_due_append_failure_restores_pending_wake_and_propagates_error() {
        let (space, owner, bot, chat, run, _message) = setup_chat_run().await;
        let log = test_log(&space, bot, owner, chat, run);

        tool(
            &space.plane,
            &log,
            ScheduleWakeCall::Schedule {
                delay_seconds: 60,
                reason: "Retry on transient append failure".to_owned(),
            },
        )
        .await
        .expect("schedule_wake succeeds");

        // Finish origin run and make the wake due now.
        space
            .record(
                Id::new(),
                "finish-origin-for-rollback",
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": run, "status": "succeeded"}),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let expected_due = Timestamp::from_microseconds(1_000_000).unwrap();
        let mut stored = space
            .plane
            .store
            .deferred_wakes()
            .deferred_wake(bot, chat, None)
            .await
            .unwrap()
            .unwrap();
        stored.due_at = Some(expected_due);
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(stored)
            .await
            .unwrap();

        // Force the RunQueued append to fail.
        space
            .record
            .refuse_next_append_matching_for_test("deferred-wake:");
        let err = fire_due(&space.plane, space.deps())
            .await
            .expect_err("fire_due must propagate RunQueued append error");
        assert!(err.contains("append failed"), "{err}");

        // The wake must be restored to Pending with original due_at and budget.
        let restored = space
            .plane
            .store
            .deferred_wakes()
            .deferred_wake(bot, chat, None)
            .await
            .unwrap()
            .expect("restored wake row exists");
        assert_eq!(restored.status, DeferredWakeStatus::Pending);
        assert_eq!(restored.due_at, Some(expected_due));
        assert_eq!(restored.consecutive_wakes, 0);

        // Retry succeeds and fires once with consecutive_wakes == 1.
        let woken = fire_due(&space.plane, space.deps())
            .await
            .expect("retry succeeds after transient failure");
        assert_eq!(woken, vec![bot]);
        let fired = space
            .plane
            .store
            .deferred_wakes()
            .deferred_wake(bot, chat, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fired.status, DeferredWakeStatus::Fired);
        assert_eq!(fired.consecutive_wakes, 1);

        // Conditional rollback must NOT clobber a newer reschedule.
        let newer_due = Timestamp::from_microseconds(9_000_000).unwrap();
        let mut rescheduled = fired.clone();
        rescheduled.status = DeferredWakeStatus::Pending;
        rescheduled.due_at = Some(newer_due);
        rescheduled.updated_at = Timestamp::from_microseconds(5_000_000).unwrap();
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(rescheduled)
            .await
            .unwrap();
        let clobbered = space
            .plane
            .store
            .deferred_wakes()
            .restore_claimed_deferred_wake(bot, chat, None, expected_due, fired.updated_at)
            .await
            .unwrap();
        assert!(!clobbered, "rollback must not overwrite a newer reschedule");
        let preserved = space
            .plane
            .store
            .deferred_wakes()
            .deferred_wake(bot, chat, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(preserved.due_at, Some(newer_due));
        assert_eq!(preserved.consecutive_wakes, 1);
    }

    #[tokio::test]
    async fn reconcile_pending_clears_stale_ghost_wakes_and_keeps_live_ones() {
        let (space, owner, bot, chat, run, message) = setup_chat_run().await;
        let now = space.plane.expiry.clock().now();
        let future_due = Timestamp::from_microseconds(now.as_microseconds() + 600_000_000).unwrap();

        let make_row = |bot_id: Id, chat_id: Id, thread_id: Option<Id>| DeferredWakeRow {
            bot_id,
            chat_id,
            thread_id,
            acting_user_id: owner,
            origin_run_id: run,
            origin_message_id: message,
            origin_automation_id: None,
            origin_attended: true,
            externally_tainted: false,
            reason: "check later".to_owned(),
            due_at: Some(future_due),
            consecutive_wakes: 0,
            status: DeferredWakeStatus::Pending,
            created_at: now,
            updated_at: now,
        };

        // 1. Live Chat wake (should survive reconciliation).
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(make_row(bot, chat, None))
            .await
            .unwrap();

        // 2. Ghost wake for a deleted Bot.
        let ghost_bot = Id::new();
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(make_row(ghost_bot, chat, None))
            .await
            .unwrap();

        // 3. Ghost wake for a deleted/missing Conversation.
        let ghost_chat = Id::new();
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(make_row(bot, ghost_chat, None))
            .await
            .unwrap();

        // 4. Ghost wake for a completed Task in a live Group.
        let group = Id::new();
        let thread = Id::new();
        let task = Id::new();
        space
            .record(
                Id::new(),
                "reconcile-completed-task",
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "name": "Ops", "owner": owner}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": thread, "chat": group, "text": "Deploy"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({
                            "task": task,
                            "group": group,
                            "root_message": thread,
                            "owner": owner,
                            "state": "ready",
                            "tags": [],
                            "needs": [],
                        }),
                    ),
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::User(owner),
                        json!({
                            "task": task,
                            "state": "completed",
                            "by": owner,
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(make_row(bot, group, Some(thread)))
            .await
            .unwrap();

        assert_eq!(
            space
                .plane
                .store
                .deferred_wakes()
                .pending_deferred_wakes_all()
                .await
                .unwrap()
                .len(),
            4
        );

        reconcile_pending(&space.plane)
            .await
            .expect("reconcile_pending succeeds");

        let remaining = space
            .plane
            .store
            .deferred_wakes()
            .pending_deferred_wakes_all()
            .await
            .unwrap();
        assert_eq!(
            remaining.len(),
            1,
            "only the live wake survives: {remaining:?}"
        );
        assert_eq!(remaining[0].bot_id, bot);
        assert_eq!(remaining[0].chat_id, chat);
        assert_eq!(remaining[0].thread_id, None);
    }
}
