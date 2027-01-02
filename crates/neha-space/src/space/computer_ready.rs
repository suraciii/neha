//! Handing a ready Hosted Computer back to the Chats that waited for it.
//!
//! A Run that yields its Supervisor queue place to the background leaves a
//! [`DeferredComputerWake`] behind. When the Computer finally comes online,
//! each wake becomes one ordinary `RunQueued` whose `input` is
//! [`COMPUTER_READY_WAKE_PROMPT`]: the Model reads the Chat as it is now and
//! decides by itself whether to continue the paused work, ask one short
//! question, or end silently with `NO_REPLY`.
//!
//! The manager only observes that the Computer is online and takes the wakes
//! ([`observe_ready`]); this module re-checks authority against the projection
//! immediately before it records anything, so an in-memory wake can never
//! outlive a moved Bot, a revoked Member, an archived Board, or the Space's own
//! shutdown.

use std::time::Instant;

use neha::diagnostics::scrub_error;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunOrigin, RunQueued};
use neha_record::state::{State, StateAccess};

use crate::server::SpaceServer;
use crate::workers::{COMPUTER_READY_WAKE_PROMPT, DeferredComputerWake, WorkerRuntime};

/// Returns the deterministic command and fingerprint for one yielded Run's
/// ready wake.
///
/// The yielded Run identifies the wake, so a replay of the same hand-off can
/// never record a second wake for the Chat it belonged to.
fn wake_command(computer: Id, yielded_run: Id) -> (Id, String) {
    let command = Id::from_deterministic(
        0,
        &[
            b"computer-ready",
            computer.to_string().as_bytes(),
            yielded_run.to_string().as_bytes(),
        ],
    );
    let fingerprint = format!("computer.ready:{computer}:{yielded_run}");
    (command, fingerprint)
}

/// Enters a coming-online Computer's ready window and takes its waiting wakes.
///
/// Returns the wakes to record when at least one Chat still waits, and `None`
/// when the Computer is offline, has no background seat and no wake, or only
/// had stale wakes. The ready window starts once: a Worker that nobody uses
/// sleeps when it ends instead of extending itself on every tick.
pub(crate) fn observe_ready(
    runtime: &WorkerRuntime,
    computer: Id,
    now: Instant,
    online: bool,
) -> Option<Vec<DeferredComputerWake>> {
    if !online {
        return None;
    }
    let wakes = runtime.observe_ready_background(computer, now);
    (!wakes.is_empty()).then_some(wakes)
}

/// Records one ready wake per Chat that may still be woken.
///
/// Every check runs under one projection read that is released before the
/// append, and the deterministic command makes a replay a no-op. A failure is
/// reported and forgotten: the wake is a courtesy to the Chat, never a state
/// the manager has to retry.
pub(crate) async fn enqueue_wakes(server: &SpaceServer, wakes: Vec<DeferredComputerWake>) {
    for wake in wakes {
        if server.is_closed() {
            return;
        }
        if !wake_still_authorized(server, &wake).await {
            continue;
        }
        let (command, fingerprint) = wake_command(wake.computer, wake.yielded_run_id);
        let Some(draft) = ready_wake_draft(&wake, command) else {
            continue;
        };
        // A Computer that became ready is the Space's own wakeup, not a User's
        // command, so the receipt names no actor.
        match crate::commit::append_request(
            &server.store,
            neha_record_sql::store::AppendRequest::new(command, fingerprint, vec![draft]),
        )
        .await
        {
            Ok(appended) => {
                if !appended.existing {
                    server.runs.enqueue_deps(&server.run_deps(), wake.bot_id);
                }
            }
            Err(error) => {
                let error_message = scrub_error(&error.to_string());
                tracing::warn!(
                    target: "neha::worker",
                    event = "worker.ready.wake_failed",
                    computer_id = %wake.computer,
                    bot_id = %wake.bot_id,
                    error_message = error_message.as_str(),
                    "a ready Computer wake was not recorded"
                );
            }
        }
    }
}

/// Whether the wake still names work its Chat may resume right now.
async fn wake_still_authorized(server: &SpaceServer, wake: &DeferredComputerWake) -> bool {
    let authorized = {
        let Ok(state) = server.state.read() else {
            return false;
        };
        wake_authorized(&state, wake)
    };
    if !authorized {
        return false;
    }
    // If this wake targets a Board Task Thread, do not wake a Task that was
    // completed, canceled, or paused while the Computer queued.
    if let Some(thread) = wake.thread_id
        && let Ok(Some(task)) = server
            .store
            .reader()
            .task_for_thread(wake.chat_id, thread)
            .await
        && !ready_wake_task_allows_wake(task.state)
    {
        return false;
    }
    true
}

/// Whether a Task's state still lets its Thread's queued Computer wake run.
///
/// A paused Task waits for the User to continue it, so waking its Chat would
/// resume work nobody asked to resume; completed and canceled Tasks are
/// likewise settled.
fn ready_wake_task_allows_wake(state: neha::record::TaskState) -> bool {
    !matches!(
        state,
        neha::record::TaskState::Completed
            | neha::record::TaskState::Canceled
            | neha::record::TaskState::Paused
    )
}

/// Applies the project's admission rules to one taken wake.
///
/// The wake is in-memory only, so everything the yielding pass relied on may
/// have changed while the Computer queued. The Bot must still live on this
/// exact Hosted Computer (a move to a Local Computer must never wake it), the
/// acting User must still be an active Space member who can read and drive the
/// Conversation, the Board must not be archived, and no earlier ready wake for
/// the same Thread may still be waiting or running.
fn wake_authorized(state: &State, wake: &DeferredComputerWake) -> bool {
    // A removed Space Member must never be woken even in a public Group or
    // Board whose `everyone` grant would otherwise pass `can_act_in_conversation`.
    if !state.users.contains_key(&wake.acting_user_id) {
        return false;
    }
    let Some(bot) = state.bots.get(&wake.bot_id) else {
        return false;
    };
    if bot.computer != wake.computer {
        return false;
    }
    match state.computers.get(&wake.computer) {
        Some(computer) if computer.kind == "hosted" => {}
        _ => return false,
    }
    if !state.reads_conversation(wake.chat_id, wake.acting_user_id)
        || !state.can_act_in_conversation(wake.chat_id, wake.bot_id, wake.acting_user_id)
    {
        return false;
    }
    if state.container_archived(wake.chat_id) {
        return false;
    }
    // Defense in depth: never wake a Chat for a Run that is still active
    // (for example if its yield did not commit).
    if state
        .runs
        .get(&wake.yielded_run_id)
        .is_some_and(|run| run.status.is_active())
    {
        return false;
    }
    // A foreground reply may still be running when the Computer comes online.
    // The wake must not be dropped for that: the Chat has one serial Run lane,
    // so the wake queues behind the reply and its Model reads the finished
    // conversation before deciding what, if anything, still needs doing.
    !ready_wake_active(state, wake)
}

/// Whether the same Discussion already holds a live ready wake.
///
/// One yielding pass per Conversation is enough: a second wake would only
/// spend another Model call reading the same Chat.
fn ready_wake_active(state: &State, wake: &DeferredComputerWake) -> bool {
    state.runs.values().any(|run| {
        run.chat == wake.chat_id
            && run.bot == wake.bot_id
            && run.thread_id == wake.thread_id
            && run.status.is_active()
            && run.input.as_deref() == Some(COMPUTER_READY_WAKE_PROMPT)
    })
}

/// Builds the one `RunQueued` draft a ready wake records.
fn ready_wake_draft(wake: &DeferredComputerWake, command: Id) -> Option<EventDraft> {
    let data = RunQueued {
        run: Id::new(),
        chat: wake.chat_id,
        bot: wake.bot_id,
        command,
        // The anchor Message routes the Run into the yielded Run's Thread.
        message: wake.origin_message_id,
        settles_command: false,
        // The Model may decide the work is over and end without a reply.
        allow_silent: true,
        // A ready wake keeps the full User tool set and approval rules.
        origin: RunOrigin::User,
        automation: None,
        origin_automation: None,
        quiet: false,
        automation_command: None,
        automation_interval: None,
        automation_generation: None,
        automation_scheduled_at: None,
        automation_manual: false,
        automation_instruction: None,
        session_time_zone: wake.session_time_zone.clone(),
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: Some(COMPUTER_READY_WAKE_PROMPT.to_owned()),
        locale: wake.locale.clone(),
        external_taint: None,
    };
    let data = serde_json::to_value(data).ok()?;
    Some(
        EventDraft::new(EventKind::RunQueued, Author::Bot(wake.bot_id), data)
            .acting(wake.acting_user_id),
    )
}

#[cfg(test)]
mod tests {
    use super::ready_wake_task_allows_wake;
    use neha::record::TaskState;

    #[test]
    fn a_paused_completed_or_canceled_task_is_not_woken() {
        for state in [TaskState::Completed, TaskState::Canceled, TaskState::Paused] {
            assert!(
                !ready_wake_task_allows_wake(state),
                "a {state:?} Task must not be woken"
            );
        }
        for state in [
            TaskState::Draft,
            TaskState::Waiting,
            TaskState::Ready,
            TaskState::Claimed,
            TaskState::InProgress,
            TaskState::Blocked,
            TaskState::Failed,
        ] {
            assert!(
                ready_wake_task_allows_wake(state),
                "a {state:?} Task may still be woken"
            );
        }
    }
}
