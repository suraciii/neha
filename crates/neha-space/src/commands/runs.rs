//! The Run command surface: stopping and reading a Run.
//!
//! This module keeps the dispatcher-facing handlers and the re-exports the
//! command surface and its tests reach. A Run's execution lives in
//! [`execution`], its resume and recovery in [`recovery`], its Computer and
//! Model adapter in [`runtime`], and the answers of MCP servers in [`mcp`].
//! The redaction rule and the early-end draft builders live in
//! [`neha_bot::run::redaction`] and [`neha_bot::run::drafts`].

mod computer;
mod context;
mod execution;
mod mcp;
mod read;
pub(crate) mod recovery;
mod runtime;
mod summary;

// The surface this module offered before its split: `crate::commands` and the
// command tests import these through `runs`.
pub(crate) use self::context::run_context;
#[cfg(test)]
pub(crate) use self::execution::hosted_computer_availability;
pub(crate) use self::execution::{
    finish_quiet_run, finish_run, hosted_computer_availability_for_run, link_allowed_origins,
    offered_tools,
};
#[cfg(test)]
pub(crate) use self::mcp::{
    append_recorded_space_management, discover_computer_mcp, run_may_manage_space,
};
pub(crate) use self::read::{
    bot_active_runs, fill_run_summaries, run_item_detail, run_list, run_trace,
};
#[cfg(not(test))]
pub(crate) use self::recovery::prepare_recovery;
#[cfg(test)]
pub(crate) use self::recovery::prepare_recovery_for_test as prepare_recovery;
pub(crate) use self::recovery::resume_run;
#[cfg(test)]
pub(crate) use self::recovery::{
    prepare_recovery_replay_for_test as prepare_recovery_replay,
    prepare_resume_replay_for_test as prepare_resume_replay, record_recovered_action,
};
#[cfg(feature = "test-support")]
pub(crate) use self::runtime::pause_process_dispatch_for_test;
pub(crate) use self::runtime::self_containers;
#[cfg(test)]
pub(crate) use self::runtime::{RedactingRuntime, VaultReasoningRedactor};
#[cfg(test)]
pub(crate) use self::runtime::{computer_mcp_action_result, computer_mcp_denial};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use neha_bot::run::redaction::Scrubbed;
#[cfg(test)]
pub(crate) use neha_bot::run::redaction::reasoning_row;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use neha_bot::run::redaction::redacted_result;
#[cfg(test)]
pub(crate) use neha_bot::run::redaction::{scrubbed_app_card, serialized_redacted};
#[cfg(test)]
pub(crate) fn content_carries_vault(
    content: &crate::mcp::McpContent,
    secrets: &crate::vault::SecretSet,
) -> bool {
    content.carries_credential(secrets)
}
#[cfg(test)]
pub(crate) use crate::vault::{distinct_forms, percent_encoded, redaction_spans};

pub(crate) use self::computer::{RunRuntime, ssh_runtime};
#[cfg(test)]
pub(crate) use crate::vault::{
    UnreadableSecret, VaultRead, read_selected_vault_value, read_selected_vault_value_bounded,
};
#[cfg(test)]
pub(crate) use crate::vault::{VaultSelection, VaultValueRef, secret_environment};
#[cfg(test)]
pub(crate) use neha_bot::approval::{
    ScriptCall, grant_folder, persistable_grant, resolve_action_path, rule_matches_at,
};
#[cfg(test)]
pub(crate) use neha_bot::approval::{
    ambiguous_path, ambiguous_path_at, lasting_rule_path, lasting_rule_path_at, lasting_scope,
    path_covers, path_matches, path_matches_at, path_parent, rule_matches, under_root,
};
#[cfg(test)]
pub(crate) use neha_bot::memory::{MemoryWrite, plan_memory};
#[cfg(test)]
pub(crate) use neha_bot::run::finish_completion;
#[cfg(test)]
pub(crate) use neha_bot::run::history_messages_for_run;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use neha_bot::run::load_resume_continuation;
#[cfg(test)]
pub(crate) use neha_bot::run::run_access;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use neha_bot::run::verify_recovered_action;
#[cfg(test)]
pub(crate) use neha_bot::run::{
    browsers_offered_in, compaction_span, history_messages, model_message, recorded_pictures,
    screens_offered_in, system_prompt, system_prompt_with_memories, unrecoverable_action_reply,
};

use super::cleanup::release_ended_executions;
use neha::id::Id;
#[cfg(test)]
use neha::record::Event;
use neha::record::{Author, EventDraft, EventKind};
use neha::seq::Seq;
use neha::surface::RunUsageResult;
use neha_space_api::responses::{RunStopResult, RunStopStatus};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::{RunStatus, RunView, State, StateAccess as _};
use neha_record::store::read::RunUsageRead;

use crate::commands::{Outcome, RunsEnv, json_error, replay_owned, store_error};

#[cfg(any(test, feature = "test-support"))]
mod read_pause {
    use neha::id::Id;
    use neha_record::pause::PauseMap;

    pub(super) static SHOW: PauseMap<Id> = PauseMap::new();
    pub(super) static STOP: PauseMap<Id> = PauseMap::new();
    pub(super) static QUIET_FINISH: PauseMap<Id> = PauseMap::new();
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_run_show_after_snapshot_for_test(
    run: Id,
) -> neha_record::pause::PauseGuard<Id> {
    read_pause::SHOW.arm(run)
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_run_stop_after_identity_for_test(
    run: Id,
) -> neha_record::pause::PauseGuard<Id> {
    read_pause::STOP.arm(run)
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn pause_quiet_finish_for_test(run: Id) -> neha_record::pause::PauseGuard<Id> {
    read_pause::QUIET_FINISH.arm(run)
}

#[cfg(any(test, feature = "test-support"))]
pub(super) async fn pause_quiet_finish_reached(run: Id) {
    read_pause::QUIET_FINISH.hit(&run).await;
}

/// Whether the account may stop the Run.
///
/// The User the Run acts for always may: stopping ends work rather than
/// widening access, so taking the Bot away must not leave their Run acting
/// with nobody able to stop it. The Bot's owner may stop it once the new
/// access no longer lets that User use the Bot; while the User may use it, its
/// Run is theirs to stop, as the Chat contract says.
#[cfg(test)]
pub(crate) fn may_stop_run(
    state: &neha_record::state::State,
    run: &neha_record::state::RunView,
    account: Id,
) -> Result<(), ApiError> {
    may_stop_run_identity(
        state,
        run.bot,
        run.chat,
        run.acting,
        run.origin,
        neha_record::state::State::run_is_board_claim_for_task(run, None),
        account,
    )
}

/// The Bot/Chat/Group authority shared by Hot and projected stop targets.
pub(crate) fn may_stop_run_identity(
    state: &neha_record::state::State,
    bot_id: Id,
    chat: Id,
    acting: Id,
    origin: neha::record::RunOrigin,
    board: bool,
    account: Id,
) -> Result<(), ApiError> {
    if state.may_stop_run(bot_id, chat, acting, origin, board, account) {
        return Ok(());
    }
    Err(ApiError::not_found("no such run"))
}

/// Stops a Run the caller acts for.
///
/// The record keeps the run and ends it at `cancelled`, which settles the
/// command that started it. A User Stop also cancels the queued main-lane
/// backlog in the same `(bot, chat, thread)` lane and cancels the pending
/// deferred wakes of that scope, so the lane goes quiet instead of starting
/// the old queue behind the stopped Run. The run's own loop holds the same
/// gate, so it sees the end at its next step, action, or append and writes
/// nothing after it.
pub(crate) async fn run_stop(
    context: &RunsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    run: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (target, _) = stop_target(context, account, run, false).await?;
    // The status read and the end it writes are one step under the Bot's gate:
    // a second stop sees the first end, and the run's own writer cannot land
    // an event after it.
    let gate = context.core.runs.gate(target.bot).await;
    let (target, status) = stop_target(context, account, run, true).await?;
    let result = serde_json::to_value(RunStopResult {
        run,
        status: RunStopStatus::Cancelled,
    })
    .map_err(json_error)?;
    match status {
        // A retried or repeated stop answers the same way: the run is stopped.
        // If a queued Run was already yielded to the background just before the
        // User clicked Stop, still drop that Run's own deferred wake so the
        // Computer leaves the queue instead of waking later, without touching
        // a live predecessor's wake in the same Conversation.
        RunStatus::Cancelled => {
            if target.subagent.is_none()
                && let Some(worker) = context.computers.worker.map(AsRef::as_ref)
            {
                worker.clear_deferred_wake_for_run(run);
            }
            context
                .core
                .store
                .record_command_result(command_id, fingerprint, account.id, result.clone())
                .await
                .map_err(store_error)?;
            Ok(Outcome {
                committed: None,
                result,
                queued: vec![target.bot],
                events: Vec::new(),
            })
        }
        // A Run that answered or failed ended on its own; a stop changes
        // nothing about it and says so. One exception is the Board Task's
        // binding: while the Task still holds it, stopping it means ending the
        // Task's remaining work, which settles the Task without writing a
        // second end for the Run.
        RunStatus::Succeeded | RunStatus::Failed if target.board => {
            settle_bound_task(context, account, command_id, fingerprint, run, target.bot).await
        }
        RunStatus::Succeeded | RunStatus::Failed => Err(ApiError::invalid_argument(
            "the run already finished; there is nothing to stop",
        )),
        // A queued Run has not started, so cancelling it ends the queue entry
        // itself without touching a Model or Computer; the queued backlog in
        // its lane ends in the same commit, and the Bot's other queued lanes
        // are offered the freed turn below.
        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting => {
            let active = target
                .active
                .as_ref()
                .ok_or_else(|| ApiError::invalid_argument("the run is no longer active"))?;
            // Ending a Task's binding settles the Task and cascades its
            // claim in the same transaction: the record has to name the
            // whole claim first, or the Run would end with its Task still
            // bound to it.
            refuse_unreadable_claim(context, run).await?;
            let descendants = stop_descendants(context, active).await?;
            let descendant_ids: HashSet<Id> = descendants.iter().map(|run| run.id).collect();
            // A queued main-lane Run that is also a descendant ends once, with
            // the descendant's own end: a second `RunFinished` for the same Run
            // would overwrite the cause the reactor reads.
            let mut backlog = authorized_lane_backlog(context, account, active).await?;
            backlog.retain(|queued| !descendant_ids.contains(&queued.id));
            for queued in &backlog {
                refuse_unreadable_claim(context, queued.id).await?;
            }
            let (thread, other_main_active) = {
                let state = context
                    .core
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                let thread = state.run_thread_id(active);
                let ending: HashSet<Id> = descendant_ids
                    .iter()
                    .copied()
                    .chain(backlog.iter().map(|queued| queued.id))
                    .collect();
                // Cancelling a queued successor leaves a live predecessor's
                // Hosted Computer wake in place; only ending the last live
                // main Run of this lane drops the lane's wakes. A `Waiting`
                // main Run shares the lane with a `Running` one, so every
                // active main Run outside this stop counts, whatever the
                // stopped Run's status.
                let other = state.runs.values().any(|other| {
                    other.id != active.id
                        && !ending.contains(&other.id)
                        && other.bot == active.bot
                        && other.chat == active.chat
                        && other.subagent.is_none()
                        && other.status.is_active()
                        && state.run_thread_id(other) == thread
                });
                (thread, other)
            };
            let mut ending_ids: Vec<Id> = descendants.iter().map(|run| run.id).collect();
            ending_ids.extend(backlog.iter().map(|run| run.id));
            let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
                &context.core.store.reader(),
                context.core.state,
                &ending_ids,
            )
            .await
            .map_err(store_error)?;
            // During a PostgreSQL rolling upgrade, an N-1 reader cannot decode
            // the new stop cause or `paused`; keep the pre-PR behavior until
            // every reader understands them.
            let paused_writable = context
                .core
                .store
                .paused_task_writable()
                .await
                .map_err(store_error)?;
            let stop_cause = paused_writable.then_some(neha::record::RunStopCause::UserStop);
            let mut drafts = crate::commands::cleanup::stop_end_events_with_cause(
                context.core,
                active,
                stop_cause,
            )
            .await?;
            {
                let state = context
                    .core
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                for descendant in &descendants {
                    drafts.extend(neha_bot::run::drafts::stop_run_drafts_with(
                        &state,
                        descendant,
                        pending_approvals.get(&descendant.id),
                    ));
                }
                for queued in &backlog {
                    drafts.extend(neha_bot::run::drafts::stop_run_drafts_with_cause(
                        &state,
                        queued,
                        pending_approvals.get(&queued.id),
                        stop_cause,
                    ));
                }
            }
            // A due deferred wake must not race this stop: while `active` is
            // still in Hot state `fire_due` sees the lane busy and cannot claim
            // the wake, so cancel the scope before the commit releases it.
            if active.subagent.is_none() && !other_main_active {
                crate::commands::deferred_wake::cancel_pending_scope_core(
                    context.core,
                    active.chat,
                    thread,
                    Some(active.bot),
                    None,
                )
                .await;
            }
            // The commit reactor settles the Task from this Run end and ends
            // every other live participant of its claim in the same batch, so
            // this writer records the Run it was asked to stop and the live
            // descendants that no Task claim owns.
            let appended = crate::commit::append(
                context.core.store,
                account.id,
                command_id,
                fingerprint,
                drafts,
                Some(result.clone()),
                None,
            )
            .await?;
            if appended.existing {
                return crate::commands::recorded_outcome(context.core.store, command_id).await;
            }
            release_ended_executions(
                context.core.runs,
                context.computers.screens,
                &appended.events,
            );
            // The User ended this Chat's main work, so every pending wake in
            // this `(bot, chat, thread)` scope must go too: the stopped Run's,
            // an earlier Run's, and a queued Run's. Other Threads of the same
            // Chat keep their wakes. A Wake the Computer still holds for the
            // lane must also go unless a live predecessor keeps it: a Desktop
            // that comes online later must not resume work the User cancelled.
            // Stopping a single Subagent leaves the parent Conversation's
            // background queue seat intact.
            if active.subagent.is_none()
                && !other_main_active
                && let Some(worker) = context.computers.worker.map(AsRef::as_ref)
            {
                worker.clear_deferred_wake_for_conversation(active.chat, active.bot, thread);
            }
            let mut queued = vec![target.bot];
            if status == RunStatus::Queued && active.subagent.is_none() {
                drop(gate);
                if target.board
                    && let Ok(extra) = crate::commands::schedule_container(
                        context.core.store,
                        context.core.state,
                        context.core.locks.groups(),
                        context.core.runs,
                        active.chat,
                        context.core.effective_max_concurrent_runs_per_bot(),
                    )
                    .await
                {
                    queued.extend(extra);
                }
                if let Ok(extra) = crate::commands::schedule_for_bot(
                    context.core.store,
                    context.core.state,
                    context.core.locks.groups(),
                    context.core.runs,
                    target.bot,
                    context.core.effective_max_concurrent_runs_per_bot(),
                )
                .await
                {
                    queued.extend(extra);
                }
                // The cancelled entry may have been the head of its lane or
                // the wake the Bot's pump was waiting for: offer the released
                // turn to the next queued lane now that the Bot's gate is
                // free.
                if let Some(deps) = context.run_wake {
                    context.core.runs.wake_queued_mains(deps, target.bot, None);
                }
            }
            Ok(Outcome {
                committed: Some(appended.last_seq),
                result,
                queued,
                events: appended.events,
            })
        }
    }
}

/// Refuses to end a Task's binding while the record cannot name its claim.
///
/// The stop of a binding Run settles the Task and ends every participant of
/// the claim with it. The reactor settles nothing on a partial claim, so the
/// stop writes nothing and answers with an error the caller can retry.
async fn refuse_unreadable_claim(context: &RunsEnv<'_>, run: Id) -> Result<(), ApiError> {
    let task = context
        .core
        .store
        .reader()
        .task_for_active_run(run)
        .await
        .map_err(store_error)?
        .filter(neha_record::state::task_chain::is_bound_task);
    match task {
        Some(task) => crate::commands::resolve_claim(context.core.store, context.core.state, &task)
            .await
            .map(|_| ()),
        None => Ok(()),
    }
}

/// Ends a Board Task whose binding Run already finished.
///
/// The Run keeps its recorded end: a second `RunFinished` would rewrite the
/// work it did. The User stopped the Task's remaining work, so the Task
/// settles to `paused`, and every live child or queued delivery of its claim
/// ends in the same transaction, because a paused Task owns no lane any more.
/// While schema 85 is not yet writable during a rolling upgrade, it settles to
/// `ready` as before so no N-1 reader sees `paused`.
async fn settle_bound_task(
    context: &RunsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    run: Id,
    bot: Id,
) -> Result<Outcome, ApiError> {
    let result = serde_json::to_value(RunStopResult {
        run,
        status: RunStopStatus::Cancelled,
    })
    .map_err(json_error)?;
    let view = context
        .core
        .store
        .reader()
        .task_for_active_run(run)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such run"))?;
    if view.owner != account.id {
        // `may_stop_run` already admitted the Task's people; the recorded
        // transition names the owner as its author.
        let _ = account;
    }
    // The Task is released and its claim ends here: the record has to name
    // the whole claim before anything is written.
    let chain =
        crate::commands::resolve_claim(context.core.store, context.core.state, &view).await?;
    let paused_writable = context
        .core
        .store
        .paused_task_writable()
        .await
        .map_err(store_error)?;
    let state = if paused_writable {
        neha::record::TaskState::Paused
    } else {
        neha::record::TaskState::Ready
    };
    let mut drafts = vec![
        EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(account.id),
            serde_json::to_value(neha::record::TaskStateChanged {
                task: view.task,
                state,
                run: None,
                bot: None,
                by: view.owner,
                reason: Some("the Task's remaining work was stopped".to_owned()),
                source: Some(neha::record::TaskTransitionSource::User),
            })
            .map_err(crate::commands::json_error)?,
        )
        .at_version(if paused_writable { 3 } else { 1 }),
    ];
    let ending_ids: Vec<Id> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        chain.ending_runs(&state)
    };
    let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
        &context.core.store.reader(),
        context.core.state,
        &ending_ids,
    )
    .await
    .map_err(store_error)?;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        drafts.extend(crate::commands::claim_cascade_drafts(
            &state,
            &chain,
            &pending_approvals,
        ));
    }
    let appended = crate::commit::append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return crate::commands::recorded_outcome(context.core.store, command_id).await;
    }
    release_ended_executions(
        context.core.runs,
        context.computers.screens,
        &appended.events,
    );
    Ok(Outcome {
        committed: Some(appended.last_seq),
        result,
        queued: vec![bot],
        events: appended.events,
    })
}

/// Chooses the newer of one SQL snapshot and the later Hot read.
///
/// `RunView::seq` is the enqueue cursor, so it does not advance when the Run
/// finishes. While SQL still says active, Hot is the complete authority: it
/// either carries the live execution body or the terminal end committed after
/// the snapshot. Once SQL is terminal, keep it unless Hot has a strictly newer
/// cursor. A missing side never hides a Run present in the other.
pub(crate) fn choose_run<'a>(
    sql: Option<&'a RunView>,
    hot: Option<&'a RunView>,
) -> Option<&'a RunView> {
    match (sql, hot) {
        (Some(sql), Some(hot)) if hot_is_newer(sql.seq, sql.status, hot) => Some(hot),
        (Some(sql), _) => Some(sql),
        (_, Some(hot)) => Some(hot),
        (None, None) => None,
    }
}

/// The shared SQL-then-Hot freshness rule for single-Run reads.
pub(crate) fn hot_is_newer(sql_seq: Seq, sql_status: RunStatus, hot: &RunView) -> bool {
    sql_status.is_active() || hot.seq > sql_seq
}

struct StopTarget {
    bot: Id,
    subagent: Option<Id>,
    /// The Run works a live Board Task Thread, so Board stop authority applies.
    board: bool,
    active: Option<RunView>,
}

/// Reads the stop target and its authoritative status under the caller's
/// current gate. Hot may be terminal even when the earlier SQL snapshot was
/// active; choosing the newer side keeps that end idempotent instead of
/// turning it into a missing Run.
async fn stop_target(
    context: &RunsEnv<'_>,
    account: &Account,
    run: Id,
    load_active_body: bool,
) -> Result<(StopTarget, RunStatus), ApiError> {
    let projected = context
        .core
        .store
        .reader()
        .run_identity(run)
        .await
        .map_err(store_error)?;
    #[cfg(any(test, feature = "test-support"))]
    read_pause::STOP.hit(&run).await;
    let active_task = context
        .core
        .store
        .reader()
        .task_for_active_run(run)
        .await
        .map_err(store_error)?;
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let hot = state.runs.get(&run);
    if hot.is_some_and(|hot| {
        projected
            .as_ref()
            .is_none_or(|projected| hot_is_newer(projected.seq, projected.status, hot))
    }) {
        let target = hot.expect("the Hot branch carries a Run");
        let board =
            neha_record::state::State::run_is_board_claim_for_task(target, active_task.as_ref());
        may_stop_run_identity(
            &state,
            target.bot,
            target.chat,
            target.acting,
            target.origin,
            board,
            account.id,
        )?;
        let status = target.status;
        return Ok((
            StopTarget {
                bot: target.bot,
                subagent: target.subagent,
                board,
                active: (load_active_body && target.status.is_active()).then(|| target.clone()),
            },
            status,
        ));
    }
    if let Some(projected) = projected {
        if projected.id != run {
            return Err(ApiError::not_found("no such run"));
        }
        // A binding Run that already ended lives only in the projection. The
        // Task still names it, and that recorded binding is the Board
        // authority: an ordinary terminal Run of the Thread keeps the ordinary
        // rule.
        let board = active_task.as_ref().is_some_and(|task| {
            task.active_run == Some(projected.id)
                && matches!(
                    task.state,
                    neha::record::TaskState::Claimed | neha::record::TaskState::Blocked
                )
        });
        may_stop_run_identity(
            &state,
            projected.bot,
            projected.chat,
            projected.acting,
            projected.origin,
            board,
            account.id,
        )?;
        let status = projected.status;
        return Ok((
            StopTarget {
                bot: projected.bot,
                subagent: projected.subagent,
                board,
                active: None,
            },
            status,
        ));
    }
    Err(ApiError::not_found("no such run"))
}

/// The live Subagent Runs one stopped Run owns, oldest first.
///
/// A Subagent Run names the Run that spawned it in `subagent_parent`; a
/// delivery Run continuing a Task claim names its predecessor there too. The
/// walk follows those links from the target and keeps every descendant whose
/// state is active (`Queued`, `Running`, or `Waiting`). It walks through a
/// descendant that already ended so a live grandchild under an ended parent is
/// still found, and it never visits a sibling or another branch of the parent
/// tree.
///
/// Every active Run is resident in Hot state, so the Hot scan finds the live
/// descendants together with their threading facts; the projection's child
/// read catches a descendant whose parent already left Hot state. The caller
/// holds the Bot's gate from this read through the append that ends them.
async fn stop_descendants(
    context: &RunsEnv<'_>,
    root: &neha_record::state::RunView,
) -> Result<Vec<neha_record::state::RunView>, ApiError> {
    /// The projection's per-parent child bound; a live child is also found
    /// through Hot state, so this only has to cover the walk through ended
    /// ancestors.
    const CHILD_LIMIT: usize = 1000;

    let mut known: HashSet<Id> = HashSet::from([root.id]);
    let mut frontier = vec![root.clone()];
    let mut live = Vec::new();
    while !frontier.is_empty() {
        let parents: HashSet<Id> = frontier.iter().map(|run| run.id).collect();
        let mut children = Vec::new();
        {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            for run in state.runs.values() {
                if run
                    .subagent_parent
                    .is_some_and(|parent| parents.contains(&parent))
                    && known.insert(run.id)
                {
                    children.push(run.clone());
                }
            }
        }
        for parent in &frontier {
            let batch = context
                .core
                .store
                .reader()
                .run_children(parent.id, parent.acting, parent.chat, CHILD_LIMIT)
                .await
                .map_err(store_error)?;
            for snapshot in batch.runs {
                if known.insert(snapshot.run.id) {
                    children.push(snapshot.run);
                }
            }
        }
        let mut next = Vec::new();
        for child in children {
            if child.status.is_active() {
                live.push(child.clone());
            }
            next.push(child);
        }
        frontier = next;
    }
    live.sort_by_key(|run| run.seq);
    Ok(live)
}

/// The queued main-lane Runs in `run`'s lane that end with its stop.
///
/// The lane is exactly `(bot, chat, thread)` for main Runs: a Subagent lane,
/// another Bot, another Thread of the same Chat, and a 1:1 Chat's other
/// Conversation stay untouched. The caller holds the Bot's gate from this
/// read through the append that records these ends.
pub(crate) fn queued_lane_backlog(state: &State, run: &RunView) -> Vec<RunView> {
    if run.subagent.is_some() {
        return Vec::new();
    }
    let thread = state.run_thread_id(run);
    // Stopping a queued Run silences the queue behind it, not the Runs that
    // were already ahead of it in the same lane.
    let behind_only = run.status == RunStatus::Queued;
    let mut backlog: Vec<RunView> = state
        .runs
        .values()
        .filter(|other| {
            other.id != run.id
                && other.bot == run.bot
                && other.chat == run.chat
                && other.subagent.is_none()
                && state.run_thread_id(other) == thread
                && other.status == RunStatus::Queued
                && (!behind_only || other.seq > run.seq)
        })
        .cloned()
        .collect();
    backlog.sort_by_key(|queued| queued.seq);
    backlog
}

/// The queued lane backlog the caller may stop.
///
/// A candidate the caller may not stop stays queued, and a candidate bound to
/// an active Board Task is admitted only through the same Board stop authority
/// as the target, so a Stop never pauses a Task the caller could not touch.
async fn authorized_lane_backlog(
    context: &RunsEnv<'_>,
    account: &Account,
    active: &RunView,
) -> Result<Vec<RunView>, ApiError> {
    let candidates = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        queued_lane_backlog(&state, active)
    };
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let candidate_ids: Vec<Id> = candidates.iter().map(|run| run.id).collect();
    let tasks = context
        .core
        .store
        .reader()
        .tasks_for_active_runs(&candidate_ids)
        .await
        .map_err(store_error)?;
    let tasks_by_run: HashMap<Id, neha_record::state::TaskView> = tasks
        .into_iter()
        .filter_map(|task| task.active_run.map(|run| (run, task)))
        .collect();
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    Ok(candidates
        .into_iter()
        .filter(|candidate| {
            let board =
                State::run_is_board_claim_for_task(candidate, tasks_by_run.get(&candidate.id));
            may_stop_run_identity(
                &state,
                candidate.bot,
                candidate.chat,
                candidate.acting,
                candidate.origin,
                board,
                account.id,
            )
            .is_ok()
        })
        .collect())
}

const RUN_ACTION_ARGUMENT_BYTES: usize = 16 * 1024;
const RUN_SHOW_BYTES: usize = 700 * 1024;

/// One action of an oversized Run, with its target kept only when recorded.
fn compact_action(action: &Value) -> Value {
    let mut compact = json!({
        "id": action["id"],
        "step": action["step"],
        "tool": action["tool"],
        "status": action["status"],
        "error": action["error"],
        "image": action["image"],
        "truncated": true,
        "output": action["output"].as_str().map(|text| {
            text.chars().take(512).collect::<String>()
        }),
    });
    // Keep the omitted-field rule: a null target, server, or optional display
    // field is absent, not an explicit null.
    for key in [
        "computer",
        "server",
        "summary",
        "result_hint",
        "refused_reason",
        "refused_computer",
    ] {
        if !action[key].is_null() {
            compact[key] = action[key].clone();
        }
    }
    compact
}

fn bounded_run(
    run: &neha_record::state::RunView,
    charms: &[summary::Charms],
    window_previews: Vec<neha::surface::WindowPreviewView>,
) -> Result<Value, ApiError> {
    let mut value = serde_json::to_value(run).map_err(json_error)?;
    if !window_previews.is_empty() {
        value["window_previews"] = serde_json::to_value(window_previews).map_err(json_error)?;
    }
    if let Some(actions) = value.get_mut("actions").and_then(Value::as_array_mut) {
        for (action, charm) in actions.iter_mut().zip(charms) {
            if let Some(summary) = &charm.summary {
                action["summary"] = Value::String(summary.clone());
            }
            if let Some(result_hint) = &charm.result_hint {
                action["result_hint"] = Value::String(result_hint.clone());
            }
        }
        for action in actions.iter_mut() {
            let Some(arguments) = action.get("arguments").cloned() else {
                continue;
            };
            let encoded = serde_json::to_string(&arguments).map_err(json_error)?;
            if encoded.len() > RUN_ACTION_ARGUMENT_BYTES {
                action["arguments"] = json!({"truncated": true, "bytes": encoded.len()});
            }
        }
    }
    if serde_json::to_vec(&value).map_err(json_error)?.len() <= RUN_SHOW_BYTES {
        return Ok(value);
    }

    // A very large run still shows its steps and a summary of its actions.
    let actions = value["actions"].as_array().cloned().unwrap_or_default();
    let compact: Vec<Value> = actions.iter().map(compact_action).collect();
    value["actions"] = Value::Array(compact);
    value["truncated"] = json!(true);
    if serde_json::to_vec(&value).map_err(json_error)?.len() <= RUN_SHOW_BYTES {
        return Ok(value);
    }

    // Keep the serialized projection as the authority for the field set. Only
    // oversized arrays are removed; scalar fields such as `usage_seq`, `quiet`,
    // and `origin` cannot disappear from this fallback.
    value["actions"] = json!([]);
    if serde_json::to_vec(&value).map_err(json_error)?.len() <= RUN_SHOW_BYTES {
        return Ok(value);
    }
    value["steps"] = json!([]);
    if serde_json::to_vec(&value).map_err(json_error)?.len() <= RUN_SHOW_BYTES {
        return Ok(value);
    }
    value["plan"] = json!([]);
    Ok(value)
}

/// Reads a queued Run's place in its Bot lane and whether the Bot is busy in
/// other Conversations, using the one rule `run_show` and `run_trace` share.
pub(super) async fn queue_state(
    context: &RunsEnv<'_>,
    run: &RunView,
) -> Result<(Option<u32>, Option<bool>), ApiError> {
    if run.status != RunStatus::Queued || run.subagent.is_some() {
        return Ok((None, None));
    }
    let position = context
        .core
        .store
        .reader()
        .queue_place(neha_record_sql::store::read::QueuePlaceQuery {
            bot: run.bot,
            chat: run.chat,
            thread: run.thread_id,
            before: run.seq,
        })
        .await
        .map_err(store_error)?;
    let busy_elsewhere = position == 1
        && context
            .core
            .runs
            .executing_main_count(run.bot, Some(run.id))
            >= context.core.effective_max_concurrent_runs_per_bot() as usize;
    Ok((Some(position), busy_elsewhere.then_some(true)))
}

/// Reads the work progress entries a Run's work surface holds now.
///
/// A Subagent Run holds no work progress. A main Run reads its Thread's or
/// 1:1 Chat's current list, falling back to the legacy per-Run plan of a
/// record written before the work-surface plan existed.
pub(crate) async fn run_work_plan_entries(
    store: &neha_record_sql::store::ProjectedStore,
    run: &RunView,
    threaded: bool,
    thread: Option<Id>,
    chat_plan: Option<&neha_record::state::WorkPlan>,
) -> Result<Vec<neha::record::PlanEntry>, ApiError> {
    if run.subagent.is_some() {
        return Ok(Vec::new());
    }
    if threaded {
        let Some(thread) = thread else {
            return Ok(run.plan.clone());
        };
        let view = store
            .reader()
            .thread(Some(run.chat), thread)
            .await
            .map_err(store_error)?;
        Ok(view
            .and_then(|view| view.work_plan)
            .map(|plan| plan.entries)
            .unwrap_or_else(|| run.plan.clone()))
    } else {
        Ok(chat_plan
            .map(|plan| plan.entries.clone())
            .unwrap_or_else(|| run.plan.clone()))
    }
}

/// Reads one Run the account acts for, with its queue position when queued.
pub(crate) async fn run_show(
    context: &RunsEnv<'_>,
    account: &Account,
    run: Id,
) -> Result<Outcome, ApiError> {
    let mut projected = context
        .core
        .store
        .reader()
        .run_snapshot(run)
        .await
        .map_err(store_error)?;
    #[cfg(any(test, feature = "test-support"))]
    read_pause::SHOW.hit(&run).await;
    let reread = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        !state.runs.contains_key(&run)
            && projected
                .as_ref()
                .is_some_and(|snapshot| snapshot.run.status.is_active())
    };
    if reread {
        projected = context
            .core
            .store
            .reader()
            .run_snapshot(run)
            .await
            .map_err(store_error)?;
    }
    let (mut selected, charms, threaded, thread, chat_plan) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let selected = choose_run(
            projected.as_ref().map(|snapshot| &snapshot.run),
            state.runs.get(&run),
        )
        .filter(|selected| selected.acting == account.id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("no such run"))?;
        let process_labels = summary::ProcessLabels::from_actions(&selected.actions);
        let home = selected
            .computer
            .or_else(|| state.bots.get(&selected.bot).map(|bot| bot.computer));
        let app = summary::AppSummaryContext {
            links: context.computers.links,
            bot: selected.bot,
            home,
        };
        let charms = selected
            .actions
            .iter()
            .map(|action| summary::for_action(&state, action, &process_labels, Some(&app)))
            .collect::<Vec<_>>();
        let threaded = state.is_threaded_container(selected.chat);
        let thread = threaded.then(|| state.run_thread(&selected));
        let chat_plan = if threaded {
            None
        } else {
            state
                .chats
                .get(&selected.chat)
                .and_then(|chat| chat.work_plan.clone())
        };
        (selected, charms, threaded, thread, chat_plan)
    };
    selected.plan = run_work_plan_entries(
        context.core.store,
        &selected,
        threaded,
        thread,
        chat_plan.as_ref(),
    )
    .await?;
    // Only a queued Run holds a place; the projection counts the earlier
    // active Runs of its Bot without scanning Hot.
    let (position, busy_elsewhere) = queue_state(context, &selected).await?;
    let window_previews = context
        .computers
        .runtime
        .lock()
        .map_err(|_| ApiError::internal("runtime state lock"))?
        .window_previews
        .list(run);
    Ok(run_outcome(show_run_value(
        &selected,
        position,
        busy_elsewhere.unwrap_or(false),
        &charms,
        window_previews,
    )?))
}

/// Reads one Run's usage total without loading its body.
///
/// A live Run answers from Hot state; a terminal Run reads only the usage
/// columns of its projection row. The caller must act for the Run, as in
/// `run_show`, so an unread Run stays indistinguishable from a missing one.
pub(crate) async fn run_usage(
    context: &RunsEnv<'_>,
    account: &Account,
    run: Id,
) -> Result<Outcome, ApiError> {
    let hot = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.runs.get(&run).map(|view| RunUsageRead {
            acting: view.acting,
            usage: view.usage,
            usage_seq: view.usage_seq,
        })
    };
    let read = match hot {
        Some(read) => read,
        None => context
            .core
            .store
            .reader()
            .run_usage(run)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::not_found("no such run"))?,
    };
    if read.acting != account.id {
        return Err(ApiError::not_found("no such run"));
    }
    Outcome::read(RunUsageResult {
        run,
        usage: read.usage,
        usage_seq: read.usage_seq,
    })
}

fn run_outcome(result: Value) -> Outcome {
    Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    }
}

fn show_run_value(
    run: &RunView,
    position: Option<u32>,
    busy_elsewhere: bool,
    charms: &[summary::Charms],
    window_previews: Vec<neha::surface::WindowPreviewView>,
) -> Result<Value, ApiError> {
    let mut value = bounded_run(run, charms, window_previews)?;
    if let Some(position) = position {
        value["position"] = json!(position);
    }
    if busy_elsewhere {
        value["busy_elsewhere"] = json!(true);
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use neha::record::RunOrigin;
    use neha::seq::Seq;
    use serde_json::json;

    use super::*;
    use neha_record::state::{ActionView, BotView, ChatStatus, ChatView, RunView, StepView};

    fn window_preview(id: Option<Id>) -> neha::surface::WindowPreviewView {
        neha::surface::WindowPreviewView {
            id,
            app_name: "Notes".to_owned(),
            window_title: Some("Inbox".to_owned()),
            state: neha::surface::WindowPreviewState::Acted,
            updated_at: neha::time::Timestamp::now(),
        }
    }

    #[test]
    fn a_compact_action_keeps_a_recorded_target_and_omits_a_missing_one() {
        let kept = compact_action(&json!({
            "id": "a1",
            "step": 1,
            "tool": "shell",
            "computer": "c1",
            "server": null,
            "status": "succeeded",
        }));
        assert_eq!(kept["computer"], json!("c1"));
        assert!(kept.get("server").is_none(), "{kept}");
        let absent = compact_action(&json!({
            "id": "a2",
            "step": 1,
            "tool": "shell",
            "status": "succeeded",
        }));
        assert!(absent.get("computer").is_none(), "{absent}");
        assert!(absent.get("server").is_none(), "{absent}");
    }

    #[test]
    fn choose_run_prefers_the_newer_side_and_keeps_one_sided_runs() {
        let mut sql = crate::commands::fixtures::run_view(None);
        sql.seq = Seq::from_i64(10).unwrap();
        sql.message = Id::new();
        let mut hot = sql.clone();
        hot.message = Id::new();
        let (sql_marker, hot_marker) = (sql.message, hot.message);
        let selected = |sql: Option<&RunView>, hot: Option<&RunView>| {
            choose_run(sql, hot).map(|run| run.message)
        };

        sql.status = RunStatus::Running;
        hot.status = RunStatus::Running;
        assert_eq!(
            selected(Some(&sql), Some(&hot)),
            Some(hot_marker),
            "Hot carries the complete active body at the shared enqueue cursor"
        );

        hot.status = RunStatus::Succeeded;
        assert_eq!(
            selected(Some(&sql), Some(&hot)),
            Some(hot_marker),
            "an end committed after an active SQL snapshot wins"
        );

        sql.status = RunStatus::Succeeded;
        hot.status = RunStatus::Running;
        assert_eq!(
            selected(Some(&sql), Some(&hot)),
            Some(sql_marker),
            "a terminal SQL row beats stale active Hot at the same cursor"
        );

        hot.seq = Seq::from_i64(11).unwrap();
        assert_eq!(
            selected(Some(&sql), Some(&hot)),
            Some(hot_marker),
            "a strictly newer Hot cursor wins over terminal SQL"
        );

        hot.seq = sql.seq;
        hot.status = RunStatus::Succeeded;
        assert_eq!(
            selected(Some(&sql), Some(&hot)),
            Some(sql_marker),
            "terminal ties keep the durable SQL body"
        );

        assert_eq!(selected(Some(&sql), None), Some(sql_marker));
        assert_eq!(selected(None, Some(&hot)), Some(hot_marker));
        sql.status = RunStatus::Running;
        assert_eq!(selected(Some(&sql), None), Some(sql_marker));
        hot.status = RunStatus::Running;
        assert_eq!(selected(None, Some(&hot)), Some(hot_marker));
        assert_eq!(selected(None, None), None);
    }

    #[tokio::test]
    async fn run_show_keeps_a_finished_runs_history() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let mut run = crate::commands::fixtures::run_view(None);
        let reply = Id::new();
        let usage = neha::usage::Usage {
            uncached_input: 10,
            cache_read: 2,
            cache_write: 1,
            output: 3,
            reasoning: 4,

            web_search_requests: 0,
        };
        run.actions.push(ActionView {
            id: Id::new(),
            step: 1,
            tool: "shell".to_owned(),
            arguments: json!({"command": "true"}),
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: neha::record::ActionStatus::Succeeded,
            output: "ok".to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            computer: None,
            refused_reason: None,
            refused_computer: None,
        });
        run.steps.push(StepView {
            index: 1,
            usage: Some(usage),
            tool_calls: 1,
            skipped: Vec::new(),

            web_activities: Vec::new(),
        });
        run.plan = vec![neha::record::PlanEntry {
            title: "Inspect the receipts".to_owned(),
            state: neha::record::PlanState::Done,
            note: None,
        }];
        {
            let mut state = space.plane.state.write().unwrap();
            state.bots.insert(
                run.bot,
                BotView {
                    description: None,
                    id: run.bot,
                    owner: run.acting,
                    owner_memory_count: None,
                    uses_personal_model: None,
                    ..crate::commands::fixtures::bot_view()
                },
            );
            state.chats.insert(
                run.chat,
                ChatView {
                    id: run.chat,
                    owner: run.acting,
                    bot: run.bot,
                    status: ChatStatus::Idle,
                    active_run: None,
                    plan: None,
                    waiting: None,
                    background: None,
                    last_message_preview: None,
                    work_plan: None,
                    work_plan_summary: None,
                },
            );
            state.runs.insert(run.id, run.clone());
            state.replies.insert(run.id, Vec::new());
            state.run_steers.insert(run.id, Vec::new());
            state
                .vault_answers
                .insert((run.id, 1, "vault-call".to_owned()), "answer".to_owned());
            state
                .memory_answers
                .insert((run.id, 1, "memory-call".to_owned()), "answer".to_owned());
        }
        space.plane.state.write().unwrap().runs.remove(&run.id);
        space
            .record(
                Id::new(),
                "finished-run",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(run.bot),
                        json!({
                            "run": run.id,
                            "chat": run.chat,
                            "bot": run.bot,
                            "command": run.command,
                            "message": run.message,
                            "settles_command": false,
                        }),
                    )
                    .acting(run.acting),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(run.bot),
                        json!({
                            "run": run.id,
                            "chat": run.chat,
                            "bot": run.bot,
                            "command": run.command,
                            "message": run.message,
                        }),
                    )
                    .acting(run.acting),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(run.bot),
                        json!({
                            "run": run.id,
                            "step": 1,
                            "action": run.actions[0].id,
                            "tool": "shell",
                            "arguments": {"command": "true"},
                        }),
                    )
                    .acting(run.acting),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(run.bot),
                        json!({
                            "run": run.id,
                            "step": 1,
                            "action": run.actions[0].id,
                            "tool": "shell",
                            "status": "succeeded",
                            "output": "ok",
                            "shell": {
                                "exit_code": 9,
                                "stdout_sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                                "stdout": "ok",
                                "stdout_truncated": false,
                                "stdout_complete": true,
                            },
                        }),
                    )
                    .acting(run.acting),
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(run.bot),
                        json!({
                            "run": run.id,
                            "step": 1,
                            "content": null,
                            "calls": [{
                                "call": "plan-1",
                                "tool": "plan",
                                "arguments": {"entries": run.plan},
                                "refused": null,
                            }],
                            "usage": usage,
                        }),
                    )
                    .acting(run.acting),
                    EventDraft::new(
                        EventKind::RunPlanned,
                        Author::Bot(run.bot),
                        json!({
                            "run": run.id,
                            "step": 1,
                            "call": "plan-1",
                            "entries": run.plan,
                        }),
                    )
                    .acting(run.acting),
                    EventDraft::new(
                        EventKind::RunStep,
                        Author::Bot(run.bot),
                        json!({
                            "run": run.id,
                            "step": 1,
                            "usage": usage,
                            "tool_calls": 1,
                        }),
                    )
                    .acting(run.acting),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(run.bot),
                        json!({
                            "run": run.id,
                            "status": "succeeded",
                            "reply": reply,
                            "usage": usage,
                        }),
                    )
                    .acting(run.acting),
                ],
                json!({}),
            )
            .await;
        {
            let state = space.plane.state.read().unwrap();
            assert!(!state.replies.contains_key(&run.id));
            assert!(!state.run_steers.contains_key(&run.id));
            assert!(state.vault_answers.is_empty());
            assert!(state.memory_answers.is_empty());
        }

        space.plane.runtime.lock().unwrap().window_previews.upsert(
            run.id,
            Id::new(),
            crate::state::window_preview::WindowPreviewUpdate {
                app_id: "com.apple.notes".to_owned(),
                app_name: "Notes".to_owned(),
                window_title: Some("Inbox".to_owned()),
                window_id: Some("native-window".to_owned()),
                fallback_key: "com.apple.notes".to_owned(),
                state: neha::surface::WindowPreviewState::Acted,
                picture: Some(std::sync::Arc::from([0xff, 0xd8, 0xff, 0xd9])),
            },
            neha::time::Timestamp::now(),
            crate::state::window_preview::PreviewRunLifetime::Finished(
                neha::time::Timestamp::now(),
            ),
        );
        let cached_preview_id = space
            .plane
            .runtime
            .lock()
            .unwrap()
            .window_previews
            .list(run.id)
            .pop()
            .and_then(|preview| preview.id)
            .expect("the cached picture has an id");
        let account = crate::identity::Account {
            id: run.acting,
            ..crate::commands::fixtures::account(false)
        };
        let shown = run_show(&space.context().runs_env(), &account, run.id)
            .await
            .unwrap()
            .result;
        assert_eq!(shown["status"], json!("succeeded"));
        assert_eq!(shown["reply"], json!(reply));
        assert_eq!(shown["usage"], json!(usage));
        assert!(
            shown["started_at"]
                .as_str()
                .is_some_and(|at| at.parse::<neha::time::Timestamp>().is_ok()),
            "run_show carries the RunStarted time: {shown}"
        );
        let shown_actions = shown["actions"].as_array().unwrap();
        assert_eq!(shown_actions.len(), run.actions.len());
        assert_eq!(shown_actions[0]["summary"], json!("true"));
        assert_eq!(shown_actions[0]["result_hint"], json!("exit 9"));
        let recorded = serde_json::to_value(&run.actions[0]).unwrap();
        let mut shown_action = shown_actions[0].clone();
        let shown_object = shown_action.as_object_mut().unwrap();
        shown_object.remove("summary");
        shown_object.remove("result_hint");
        assert_eq!(shown_action, recorded);
        assert_eq!(shown["steps"], json!(run.steps));
        assert_eq!(shown["plan"], json!(run.plan));
        assert_eq!(shown["window_previews"][0]["id"], json!(cached_preview_id));
        assert_eq!(shown["window_previews"][0]["app_name"], json!("Notes"));
        // The declared answer keeps the action's arguments the wire carries.
        let typed: neha_space_api::responses::RunShowResult =
            serde_json::from_value(shown.clone()).expect("the run_show answer fits its type");
        assert!(typed.started_at.is_some());
        assert_eq!(typed.actions[0].arguments, Some(json!({"command": "true"})));
        assert_eq!(typed.actions[0].summary.as_deref(), Some("true"));
        assert_eq!(typed.actions[0].result_hint.as_deref(), Some("exit 9"));
    }

    #[test]
    fn a_truncated_run_keeps_the_projection_fields_and_usage_seq() {
        let mut run = crate::commands::fixtures::run_view(None);
        run.origin = RunOrigin::Automation;
        run.quiet = true;
        run.usage = Some(neha::usage::Usage {
            uncached_input: 30,
            cache_read: 4,
            cache_write: 5,
            output: 6,
            reasoning: 7,

            web_search_requests: 0,
        });
        run.usage_seq = Seq::from_i64(42).unwrap();
        run.actions.push(ActionView {
            id: Id::new(),
            step: 1,
            tool: "shell".to_owned(),
            arguments: json!({"command": "true"}),
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: neha::record::ActionStatus::Succeeded,
            output: "x".repeat(RUN_SHOW_BYTES + 1),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            computer: None,
            refused_reason: None,
            refused_computer: None,
        });
        run.steps = (0..20_000)
            .map(|index| StepView {
                index: u32::try_from(index).unwrap(),
                usage: Some(neha::usage::Usage {
                    uncached_input: 1,
                    ..neha::usage::Usage::default()
                }),
                tool_calls: 0,
                skipped: Vec::new(),
                web_activities: Vec::new(),
            })
            .collect();

        let projected = serde_json::to_value(&run).unwrap();
        let preview = window_preview(Some(Id::new()));
        let value = bounded_run(&run, &[], vec![preview.clone()]).unwrap();
        assert_eq!(value["truncated"], true);
        assert_eq!(value["actions"], json!([]));
        assert_eq!(value["steps"], json!([]));
        assert_eq!(value["usage_seq"], json!(run.usage_seq));
        assert_eq!(value["usage"], json!(run.usage));
        assert_eq!(value["quiet"], true);
        assert_eq!(value["origin"], "automation");
        assert_eq!(value["window_previews"], json!([preview]));
        assert!(
            serde_json::to_vec(&value).unwrap().len() <= RUN_SHOW_BYTES,
            "the fallback stays inside the command-frame budget"
        );

        let projected_keys: BTreeSet<_> = projected.as_object().unwrap().keys().collect();
        let value_keys: BTreeSet<_> = value.as_object().unwrap().keys().collect();
        assert!(
            projected_keys.is_subset(&value_keys),
            "the fallback must keep every projected wire field"
        );
        let decoded: RunView = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.usage_seq, run.usage_seq);
        assert_eq!(decoded.usage, run.usage);
        assert_eq!(decoded.quiet, run.quiet);
        assert_eq!(decoded.origin, run.origin);
    }

    #[test]
    fn a_compact_action_keeps_its_summary_and_result_hint() {
        let mut run = crate::commands::fixtures::run_view(None);
        run.actions.push(ActionView {
            id: Id::new(),
            step: 1,
            tool: "shell".to_owned(),
            arguments: json!({"command": "false"}),
            server: None,
            computer: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: neha::record::ActionStatus::Failed,
            output: "x".repeat(RUN_SHOW_BYTES + 1),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            refused_reason: None,
            refused_computer: None,
        });
        let charms = vec![summary::Charms {
            summary: Some("run check".to_owned()),
            result_hint: Some("exit 2".to_owned()),
        }];
        let value = bounded_run(&run, &charms, Vec::new()).unwrap();
        assert_eq!(value["truncated"], true);
        assert_eq!(value["actions"][0]["summary"], json!("run check"));
        assert_eq!(value["actions"][0]["result_hint"], json!("exit 2"));
        assert!(value.get("window_previews").is_none());
    }

    #[tokio::test]
    async fn a_stop_batch_signals_every_execution_it_ended() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let named = Id::new();
        let cascaded = Id::new();
        let (_named_hold, named_cancel) = space.plane.runs.hold_cancel(named);
        let (_cascaded_hold, cascaded_cancel) = space.plane.runs.hold_cancel(cascaded);
        let ended = |run: Id| Event {
            seq: Seq::ZERO,
            kind: EventKind::RunFinished,
            version: neha::record::KIND_VERSION,
            at: neha::time::Timestamp::UNIX_EPOCH,
            author: Author::Bot(Id::new()),
            acting: None,
            command: None,
            data: json!({"run": run, "status": "cancelled"}),
        };

        // Besides the Run the User named, the batch holds a Run the Board
        // reactor ended: both executions must learn their end.
        let ctx = space.context();
        release_ended_executions(ctx.runs(), ctx.screens(), &[ended(named), ended(cascaded)]);

        assert!(
            named_cancel.is_cancelled(),
            "the Run the User named is signalled"
        );
        assert!(
            cascaded_cancel.is_cancelled(),
            "a Run the same batch ended is signalled too"
        );
    }

    /// A User's Stop ends the Chat's work, so a Wake the Computer still holds
    /// for that Chat must go with it and the queue seat it kept.
    #[tokio::test]
    async fn stopping_a_run_clears_its_conversation_background_wake() {
        use neha::record::{Author, EventDraft, EventKind};

        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let message = Id::new();
        let started = json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": message,
        });
        let mut queued = started.clone();
        queued["settles_command"] = json!(false);
        space
            .record(
                Id::new(),
                "stop-clears-wake",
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
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Neha",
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
                        json!({"message": message, "chat": chat, "text": "open the report"}),
                    ),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued).acting(owner),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(bot), started).acting(owner),
                ],
                json!({}),
            )
            .await;
        let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap();
        worker.set_background_wake_for_test(
            computer,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        );
        worker.set_deferred_wake_for_test(crate::workers::DeferredComputerWake {
            computer,
            chat_id: chat,
            bot_id: bot,
            acting_user_id: owner,
            origin_message_id: message,
            thread_id: None,
            locale: Some("en-US".to_owned()),
            session_time_zone: Some("Asia/Tokyo".to_owned()),
            yielded_run_id: Id::new(),
            created_at: std::time::Instant::now(),
        });
        assert!(worker.has_background_wake(computer));

        let account = crate::identity::Account {
            id: owner,
            ..crate::commands::fixtures::account(true)
        };
        let outcome = run_stop(
            &space.context_with_worker(&worker).runs_env(),
            &account,
            Id::new(),
            format!("stop:{run}"),
            run,
        )
        .await
        .expect("the stop is accepted");

        assert_eq!(outcome.result["status"], json!("cancelled"));
        assert!(
            !worker.has_deferred_wakes(computer),
            "a Stop drops the Wake its Conversation left behind"
        );
        assert!(
            !worker.has_background_wake(computer),
            "and the seat goes with the last Wake"
        );
    }

    async fn deferred_wake_fixture(
        key: &str,
        runs: &[(&str, RunStatus)],
    ) -> (
        crate::commands::fixtures::TestSpace,
        Id,
        Id,
        Id,
        Id,
        Vec<Id>,
    ) {
        use neha::record::{Author, EventDraft, EventKind};

        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let mut drafts = vec![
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
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                    "sharing": "shared",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Neha",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
        ];
        let mut run_ids = Vec::new();
        for (label, status) in runs {
            let run = Id::new();
            let message = Id::new();
            run_ids.push(run);
            drafts.push(EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": message, "chat": chat, "text": format!("run {label}")}),
            ));
            drafts.push(
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message,
                        "settles_command": false,
                    }),
                )
                .acting(owner),
            );
            if *status != RunStatus::Queued {
                drafts.push(
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": message,
                        }),
                    )
                    .acting(owner),
                );
            }
            if *status == RunStatus::Waiting {
                drafts.push(
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(bot),
                        json!({"run": run, "reason": "control"}),
                    )
                    .acting(owner),
                );
            }
            if status.is_terminal() {
                drafts.push(
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "status": status.as_str(),
                            "reply": null,
                            "usage": null,
                            "error": null,
                        }),
                    )
                    .acting(owner),
                );
            }
        }
        space.record(Id::new(), key, drafts, json!({})).await;
        (space, owner, computer, bot, chat, run_ids)
    }

    fn deferred_wake_for(
        computer: Id,
        chat: Id,
        bot: Id,
        owner: Id,
        yielded_run_id: Id,
    ) -> crate::workers::DeferredComputerWake {
        crate::workers::DeferredComputerWake {
            computer,
            chat_id: chat,
            bot_id: bot,
            acting_user_id: owner,
            origin_message_id: Id::new(),
            thread_id: None,
            locale: Some("en-US".to_owned()),
            session_time_zone: Some("Asia/Tokyo".to_owned()),
            yielded_run_id,
            created_at: std::time::Instant::now(),
        }
    }

    /// Cancelling a queued successor must keep a live predecessor's deferred
    /// wake; stopping the last active main Run still clears it.
    #[tokio::test]
    async fn stopping_a_queued_successor_keeps_a_live_predecessors_deferred_wake() {
        let (space, owner, computer, bot, chat, runs) = deferred_wake_fixture(
            "stop-queued-successor-wake",
            &[
                ("main", RunStatus::Running),
                ("successor", RunStatus::Queued),
            ],
        )
        .await;
        let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap();
        worker.set_background_wake_for_test(
            computer,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        );
        worker.set_deferred_wake_for_test(deferred_wake_for(computer, chat, bot, owner, runs[0]));
        let account = crate::identity::Account {
            id: owner,
            ..crate::commands::fixtures::account(true)
        };

        let outcome = run_stop(
            &space.context_with_worker(&worker).runs_env(),
            &account,
            Id::new(),
            format!("stop:{}", runs[1]),
            runs[1],
        )
        .await
        .expect("cancelling the queued successor succeeds");
        assert_eq!(outcome.result["status"], json!("cancelled"));
        assert!(
            worker.has_deferred_wakes(computer) && worker.has_background_wake(computer),
            "cancelling a queued successor must leave its live predecessor's deferred wake"
        );

        let outcome = run_stop(
            &space.context_with_worker(&worker).runs_env(),
            &account,
            Id::new(),
            format!("stop:{}", runs[0]),
            runs[0],
        )
        .await
        .expect("stopping the running predecessor succeeds");
        assert_eq!(outcome.result["status"], json!("cancelled"));
        assert!(
            !worker.has_deferred_wakes(computer) && !worker.has_background_wake(computer),
            "stopping the last active main Run clears the conversation's deferred wake"
        );
    }

    #[tokio::test]
    async fn stopping_a_lone_queued_run_still_clears_its_deferred_wake() {
        let (space, owner, computer, bot, chat, runs) =
            deferred_wake_fixture("stop-lone-queued-wake", &[("only", RunStatus::Queued)]).await;
        let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap();
        worker.set_background_wake_for_test(
            computer,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        );
        worker.set_deferred_wake_for_test(deferred_wake_for(computer, chat, bot, owner, runs[0]));
        let account = crate::identity::Account {
            id: owner,
            ..crate::commands::fixtures::account(true)
        };

        let outcome = run_stop(
            &space.context_with_worker(&worker).runs_env(),
            &account,
            Id::new(),
            format!("stop:{}", runs[0]),
            runs[0],
        )
        .await
        .expect("cancelling the lone queued Run succeeds");
        assert_eq!(outcome.result["status"], json!("cancelled"));
        assert!(
            !worker.has_deferred_wakes(computer) && !worker.has_background_wake(computer),
            "cancelling a lone queued Run clears its deferred wake"
        );
    }

    /// Stopping a Subagent must leave the parent Conversation's background
    /// wake intact, whereas an idempotent Stop on an already-cancelled main
    /// Run still clears that Conversation's deferred wake.
    #[tokio::test]
    async fn stopping_subagent_keeps_parent_wake_and_cancelled_main_stop_clears_it() {
        use neha::record::{Author, EventDraft, EventKind};

        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let main_run = Id::new();
        let sub_run = Id::new();
        let sub_id = Id::new();
        let message = Id::new();
        space
            .record(
                Id::new(),
                "stop-subagent-and-cancelled-wake",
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
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Neha",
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
                        json!({"message": message, "chat": chat, "text": "open the report"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": main_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": message,
                            "settles_command": false,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": main_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": main_run, "status": "cancelled"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": sub_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": message,
                            "settles_command": false,
                            "origin": "subagent",
                            "subagent": sub_id,
                            "subagent_parent": main_run,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap();
        worker.set_background_wake_for_test(
            computer,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        );
        worker.set_deferred_wake_for_test(crate::workers::DeferredComputerWake {
            computer,
            chat_id: chat,
            bot_id: bot,
            acting_user_id: owner,
            origin_message_id: message,
            thread_id: None,
            locale: Some("en-US".to_owned()),
            session_time_zone: Some("Asia/Tokyo".to_owned()),
            yielded_run_id: main_run,
            created_at: std::time::Instant::now(),
        });

        let account = crate::identity::Account {
            id: owner,
            ..crate::commands::fixtures::account(true)
        };
        // Stopping the Subagent must not clear the parent Chat's wake.
        run_stop(
            &space.context_with_worker(&worker).runs_env(),
            &account,
            Id::new(),
            format!("stop:{sub_run}"),
            sub_run,
        )
        .await
        .expect("stopping the subagent succeeds");
        assert!(
            worker.has_deferred_wakes(computer) && worker.has_background_wake(computer),
            "stopping a Subagent must leave the parent Chat's background wake intact"
        );

        // An idempotent Stop on the already-cancelled main Run still clears the wake.
        let outcome = run_stop(
            &space.context_with_worker(&worker).runs_env(),
            &account,
            Id::new(),
            format!("stop:{main_run}"),
            main_run,
        )
        .await
        .expect("stopping the already-cancelled main run succeeds");
        assert_eq!(outcome.result["status"], json!("cancelled"));
        assert!(
            !worker.has_deferred_wakes(computer) && !worker.has_background_wake(computer),
            "idempotent Stop on a cancelled main Run must clear its background wake"
        );
    }

    async fn insert_deferred_wake_for(
        space: &crate::commands::fixtures::TestSpace,
        bot: Id,
        chat: Id,
        acting: Id,
        origin_run: Id,
    ) {
        insert_deferred_wake_in(space, bot, chat, None, acting, origin_run).await;
    }

    async fn insert_deferred_wake_in(
        space: &crate::commands::fixtures::TestSpace,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        acting: Id,
        origin_run: Id,
    ) {
        use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

        let now = space.plane.expiry.clock().now();
        space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(DeferredWakeRow {
                bot_id: bot,
                chat_id: chat,
                thread_id: thread,
                acting_user_id: acting,
                origin_run_id: origin_run,
                origin_message_id: Id::new(),
                origin_automation_id: None,
                origin_attended: true,
                externally_tainted: false,
                reason: "check later".to_owned(),
                due_at: Some(
                    neha::time::Timestamp::from_microseconds(now.as_microseconds() + 600_000_000)
                        .unwrap(),
                ),
                consecutive_wakes: 0,
                status: DeferredWakeStatus::Pending,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
    }

    struct ThreadedLaneFixture {
        space: crate::commands::fixtures::TestSpace,
        owner: Id,
        alice: Id,
        bob: Id,
        bot: Id,
        other_bot: Id,
        group: Id,
        bot_chat: Id,
        chat_message: Id,
        thread_a: Id,
        thread_b: Id,
        reply_a: Id,
        reply_a2: Id,
        reply_b: Id,
    }

    async fn threaded_lane_fixture(key: &str) -> ThreadedLaneFixture {
        use neha::record::{Author, EventDraft, EventKind};

        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let alice = Id::new();
        let bob = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let bot_chat = Id::new();
        let other_bot_chat = Id::new();
        let chat_message = Id::new();
        let group = Id::new();
        let thread_a = Id::new();
        let thread_b = Id::new();
        let reply_a = Id::new();
        let reply_a2 = Id::new();
        let reply_b = Id::new();
        let drafts = vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(alice),
                json!({"display_name": "Alice", "is_admin": false}),
            ),
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(bob),
                json!({"display_name": "Bob", "is_admin": false}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                    "sharing": "shared",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Neha",
                    "computer": computer,
                    "chat": bot_chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat": bot_chat, "owner": owner, "bot": bot}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": chat_message, "chat": bot_chat, "text": "chat message"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": other_bot,
                    "owner": owner,
                    "name": "Second",
                    "computer": computer,
                    "chat": other_bot_chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat": other_bot_chat, "owner": owner, "bot": other_bot}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Lane"}),
            ),
            EventDraft::new(
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({
                    "group": group,
                    "principal": {"kind": "bot", "id": bot},
                    "role": "post",
                }),
            ),
            EventDraft::new(
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({
                    "group": group,
                    "principal": {"kind": "bot", "id": other_bot},
                    "role": "post",
                }),
            ),
            EventDraft::new(
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({
                    "group": group,
                    "principal": {"kind": "user", "id": alice},
                    "role": "post",
                }),
            ),
            EventDraft::new(
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({
                    "group": group,
                    "principal": {"kind": "user", "id": bob},
                    "role": "post",
                }),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": thread_a, "chat": group, "text": "thread a"}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": thread_b, "chat": group, "text": "thread b"}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": reply_a, "chat": group, "reply_to": thread_a, "text": "a"}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": reply_a2, "chat": group, "reply_to": thread_a, "text": "a2"}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": reply_b, "chat": group, "reply_to": thread_b, "text": "b"}),
            ),
        ];
        space.record(Id::new(), key, drafts, json!({})).await;
        ThreadedLaneFixture {
            space,
            owner,
            alice,
            bob,
            bot,
            other_bot,
            group,
            bot_chat,
            chat_message,
            thread_a,
            thread_b,
            reply_a,
            reply_a2,
            reply_b,
        }
    }

    async fn record_lane_runs(
        space: &crate::commands::fixtures::TestSpace,
        key: &str,
        acting: Id,
        runs: &[(Id, Id, Id, Id, bool)],
    ) {
        let mut drafts = Vec::new();
        for &(run, bot, chat, message, started) in runs {
            drafts.extend(lane_run_drafts(
                acting,
                run,
                bot,
                chat,
                message,
                started,
                json!({}),
            ));
        }
        space.record(Id::new(), key, drafts, json!({})).await;
    }

    fn lane_run_drafts(
        acting: Id,
        run: Id,
        bot: Id,
        chat: Id,
        message: Id,
        started: bool,
        extra: serde_json::Value,
    ) -> Vec<EventDraft> {
        use neha::record::{Author, EventDraft, EventKind};

        let command = Id::new();
        let mut queued = json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": command,
            "message": message,
            "settles_command": false,
            "origin": "user",
        });
        if let Some(extra) = extra.as_object() {
            for (key, value) in extra {
                queued[key] = value.clone();
            }
        }
        let mut drafts =
            vec![EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued).acting(acting)];
        if started {
            drafts.push(
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": message,
                    }),
                )
                .acting(acting),
            );
        }
        drafts
    }

    fn stopped_ends(outcome: &crate::commands::Outcome) -> Vec<(Id, String, Option<String>)> {
        outcome
            .events
            .iter()
            .filter(|event| event.kind == EventKind::RunFinished)
            .map(|event| {
                (
                    serde_json::from_value(event.data["run"].clone()).unwrap(),
                    event.data["status"].as_str().unwrap().to_owned(),
                    event
                        .data
                        .get("stop_cause")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn stopping_a_running_run_cancels_queued_backlog_in_its_lane_only() {
        let fixture = threaded_lane_fixture("stop-running-lane-backlog").await;
        let target = Id::new();
        let backlog_a = Id::new();
        let backlog_b = Id::new();
        let other_thread = Id::new();
        let other_bot_run = Id::new();
        let other_chat_run = Id::new();
        let queued_subagent = Id::new();
        let subagent = Id::new();
        let unrelated_parent = Id::new();
        record_lane_runs(
            &fixture.space,
            "stop-running-lane-backlog-runs",
            fixture.owner,
            &[
                (target, fixture.bot, fixture.group, fixture.reply_a, true),
                (
                    backlog_a,
                    fixture.bot,
                    fixture.group,
                    fixture.reply_a2,
                    false,
                ),
                (
                    backlog_b,
                    fixture.bot,
                    fixture.group,
                    fixture.reply_a2,
                    false,
                ),
                (
                    other_thread,
                    fixture.bot,
                    fixture.group,
                    fixture.reply_b,
                    false,
                ),
                (
                    other_bot_run,
                    fixture.other_bot,
                    fixture.group,
                    fixture.reply_a,
                    false,
                ),
            ],
        )
        .await;
        fixture
            .space
            .record(
                Id::new(),
                "stop-running-lane-backlog-extra-runs",
                [
                    lane_run_drafts(
                        fixture.owner,
                        queued_subagent,
                        fixture.bot,
                        fixture.group,
                        fixture.reply_a,
                        false,
                        json!({
                            "origin": "subagent",
                            "subagent": subagent,
                            "subagent_title": "Research",
                            "subagent_parent": unrelated_parent,
                            "input": "Find X",
                        }),
                    ),
                    lane_run_drafts(
                        fixture.owner,
                        other_chat_run,
                        fixture.bot,
                        fixture.bot_chat,
                        fixture.chat_message,
                        false,
                        json!({}),
                    ),
                ]
                .concat(),
                json!({}),
            )
            .await;
        let account = crate::identity::Account {
            id: fixture.owner,
            ..crate::commands::fixtures::account(true)
        };
        let outcome = run_stop(
            &fixture.space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{target}"),
            target,
        )
        .await
        .expect("stopping the running Run succeeds");
        assert_eq!(outcome.result["status"], json!("cancelled"));

        let ends = stopped_ends(&outcome);
        assert_eq!(
            ends.len(),
            3,
            "the target and its two queued lane successors end: {ends:?}"
        );
        for run in [target, backlog_a, backlog_b] {
            let end = ends
                .iter()
                .find(|(ended, _, _)| *ended == run)
                .expect("the stopped lane Run records its end");
            assert_eq!(end.1, "cancelled");
            assert_eq!(
                end.2.as_deref(),
                Some("user_stop"),
                "the User's Stop names the lane cancellation"
            );
        }
        assert!(
            ends.iter().all(|(ended, _, _)| *ended != other_thread
                && *ended != other_bot_run
                && *ended != other_chat_run
                && *ended != queued_subagent),
            "another Thread, another Bot, another Chat, and a Subagent lane keep their queued Runs: {ends:?}"
        );
        let reader = fixture.space.plane.store.reader();
        for run in [target, backlog_a, backlog_b] {
            let view = reader
                .run_by_id(run)
                .await
                .unwrap()
                .expect("the ended Run stays in the projection");
            assert_eq!(view.status, RunStatus::Cancelled);
        }
        {
            let state = fixture.space.plane.state.read().unwrap();
            for run in [target, backlog_a, backlog_b] {
                assert!(
                    !state.runs.contains_key(&run),
                    "the ended Run leaves Hot state: {run}"
                );
            }
            for run in [other_thread, other_bot_run, other_chat_run, queued_subagent] {
                assert_eq!(
                    state
                        .runs
                        .get(&run)
                        .expect("the queued Run stays in Hot state")
                        .status,
                    RunStatus::Queued
                );
            }
        }
    }

    #[tokio::test]
    async fn stopping_a_run_cancels_pending_deferred_wakes_in_its_lane_only() {
        let fixture = threaded_lane_fixture("stop-lane-deferred-wakes").await;
        let target = Id::new();
        let other_thread = Id::new();
        let other_bot_run = Id::new();
        let other_chat_run = Id::new();
        record_lane_runs(
            &fixture.space,
            "stop-lane-deferred-wakes-runs",
            fixture.owner,
            &[
                (target, fixture.bot, fixture.group, fixture.reply_a, true),
                (
                    other_thread,
                    fixture.bot,
                    fixture.group,
                    fixture.reply_b,
                    false,
                ),
                (
                    other_bot_run,
                    fixture.other_bot,
                    fixture.group,
                    fixture.reply_a,
                    false,
                ),
            ],
        )
        .await;
        fixture
            .space
            .record(
                Id::new(),
                "stop-lane-deferred-wakes-other-chat-run",
                lane_run_drafts(
                    fixture.owner,
                    other_chat_run,
                    fixture.bot,
                    fixture.bot_chat,
                    fixture.chat_message,
                    false,
                    json!({}),
                ),
                json!({}),
            )
            .await;
        insert_deferred_wake_in(
            &fixture.space,
            fixture.bot,
            fixture.group,
            Some(fixture.thread_a),
            fixture.owner,
            target,
        )
        .await;
        insert_deferred_wake_in(
            &fixture.space,
            fixture.bot,
            fixture.group,
            Some(fixture.thread_b),
            fixture.owner,
            other_thread,
        )
        .await;
        insert_deferred_wake_in(
            &fixture.space,
            fixture.other_bot,
            fixture.group,
            Some(fixture.thread_a),
            fixture.owner,
            other_bot_run,
        )
        .await;
        insert_deferred_wake_in(
            &fixture.space,
            fixture.bot,
            fixture.bot_chat,
            None,
            fixture.owner,
            other_chat_run,
        )
        .await;
        let mut changes = fixture.space.plane.deferred_wake_changes();
        let account = crate::identity::Account {
            id: fixture.owner,
            ..crate::commands::fixtures::account(true)
        };
        run_stop(
            &fixture.space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{target}"),
            target,
        )
        .await
        .expect("stopping the running Run succeeds");

        let wakes = fixture.space.plane.store.deferred_wakes();
        assert!(
            wakes
                .deferred_wake(fixture.bot, fixture.group, Some(fixture.thread_a))
                .await
                .unwrap()
                .is_none(),
            "the stopped lane's pending wake is cancelled"
        );
        let other_thread_wake = wakes
            .deferred_wake(fixture.bot, fixture.group, Some(fixture.thread_b))
            .await
            .unwrap()
            .expect("another Thread of the same Chat keeps its wake");
        assert_eq!(
            other_thread_wake.status,
            neha_record::store::deferred_wake::DeferredWakeStatus::Pending
        );
        let other_bot_wake = wakes
            .deferred_wake(fixture.other_bot, fixture.group, Some(fixture.thread_a))
            .await
            .unwrap()
            .expect("another Bot in the same Thread keeps its wake");
        assert_eq!(
            other_bot_wake.status,
            neha_record::store::deferred_wake::DeferredWakeStatus::Pending
        );
        let other_chat_wake = wakes
            .deferred_wake(fixture.bot, fixture.bot_chat, None)
            .await
            .unwrap()
            .expect("another Chat of the same Bot keeps its wake");
        assert_eq!(
            other_chat_wake.status,
            neha_record::store::deferred_wake::DeferredWakeStatus::Pending
        );
        assert_eq!(
            changes
                .try_recv()
                .expect("a deferred wake change broadcast"),
            (fixture.group, Some(fixture.thread_a))
        );
    }

    #[tokio::test]
    async fn stopping_a_queued_run_cancels_the_queued_runs_behind_it_in_its_lane() {
        let fixture = threaded_lane_fixture("stop-queued-lane-backlog").await;
        let target = Id::new();
        let behind = Id::new();
        let other_thread = Id::new();
        let other_bot_run = Id::new();
        record_lane_runs(
            &fixture.space,
            "stop-queued-lane-backlog-runs",
            fixture.owner,
            &[
                (target, fixture.bot, fixture.group, fixture.reply_a, false),
                (behind, fixture.bot, fixture.group, fixture.reply_a2, false),
                (
                    other_thread,
                    fixture.bot,
                    fixture.group,
                    fixture.reply_b,
                    false,
                ),
                (
                    other_bot_run,
                    fixture.other_bot,
                    fixture.group,
                    fixture.reply_a,
                    false,
                ),
            ],
        )
        .await;
        insert_deferred_wake_in(
            &fixture.space,
            fixture.bot,
            fixture.group,
            Some(fixture.thread_a),
            fixture.owner,
            target,
        )
        .await;
        insert_deferred_wake_in(
            &fixture.space,
            fixture.bot,
            fixture.group,
            Some(fixture.thread_b),
            fixture.owner,
            other_thread,
        )
        .await;
        let account = crate::identity::Account {
            id: fixture.owner,
            ..crate::commands::fixtures::account(true)
        };
        let outcome = run_stop(
            &fixture.space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{target}"),
            target,
        )
        .await
        .expect("stopping the queued Run succeeds");
        assert_eq!(outcome.result["status"], json!("cancelled"));

        let ends = stopped_ends(&outcome);
        assert_eq!(
            ends.len(),
            2,
            "the queued target and the Run behind it end: {ends:?}"
        );
        for run in [target, behind] {
            let end = ends
                .iter()
                .find(|(ended, _, _)| *ended == run)
                .expect("the stopped lane Run records its end");
            assert_eq!(end.1, "cancelled");
            assert_eq!(end.2.as_deref(), Some("user_stop"));
        }
        assert!(
            ends.iter()
                .all(|(ended, _, _)| *ended != other_thread && *ended != other_bot_run),
            "another Thread and another Bot keep their queued Runs: {ends:?}"
        );
        let reader = fixture.space.plane.store.reader();
        for run in [target, behind] {
            let view = reader
                .run_by_id(run)
                .await
                .unwrap()
                .expect("the ended Run stays in the projection");
            assert_eq!(view.status, RunStatus::Cancelled);
        }
        {
            let state = fixture.space.plane.state.read().unwrap();
            for run in [target, behind] {
                assert!(
                    !state.runs.contains_key(&run),
                    "the ended queued Run leaves Hot state: {run}"
                );
            }
            for run in [other_thread, other_bot_run] {
                assert_eq!(
                    state
                        .runs
                        .get(&run)
                        .expect("the queued Run stays in Hot state")
                        .status,
                    RunStatus::Queued
                );
            }
        }
        let wakes = fixture.space.plane.store.deferred_wakes();
        assert!(
            wakes
                .deferred_wake(fixture.bot, fixture.group, Some(fixture.thread_a))
                .await
                .unwrap()
                .is_none(),
            "stopping a queued Run also cancels its lane's pending wake"
        );
        assert!(
            wakes
                .deferred_wake(fixture.bot, fixture.group, Some(fixture.thread_b))
                .await
                .unwrap()
                .is_some(),
            "another Thread's pending wake stays"
        );
    }

    #[tokio::test]
    async fn stopping_a_running_run_cancels_its_own_deferred_wake() {
        let (space, owner, _computer, bot, chat, runs) =
            deferred_wake_fixture("stop-cancels-own-wake", &[("main", RunStatus::Running)]).await;
        let run = runs[0];
        insert_deferred_wake_for(&space, bot, chat, owner, run).await;
        let mut changes = space.plane.deferred_wake_changes();
        let account = crate::identity::Account {
            id: owner,
            ..crate::commands::fixtures::account(true)
        };
        let outcome = run_stop(
            &space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{run}"),
            run,
        )
        .await
        .expect("stopping the running Run succeeds");
        assert_eq!(outcome.result["status"], json!("cancelled"));
        assert!(
            space
                .plane
                .store
                .deferred_wakes()
                .deferred_wake(bot, chat, None)
                .await
                .unwrap()
                .is_none(),
            "the stopped Run's deferred wake is cancelled"
        );
        assert_eq!(
            changes
                .try_recv()
                .expect("a deferred wake change broadcast"),
            (chat, None)
        );
    }

    #[tokio::test]
    async fn stopping_a_running_run_cancels_every_pending_wake_in_its_scope() {
        let (space, owner, _computer, bot, chat, runs) = deferred_wake_fixture(
            "stop-cancels-earlier-wake",
            &[
                ("predecessor", RunStatus::Succeeded),
                ("successor", RunStatus::Running),
            ],
        )
        .await;
        let (predecessor, successor) = (runs[0], runs[1]);
        insert_deferred_wake_for(&space, bot, chat, owner, predecessor).await;
        let account = crate::identity::Account {
            id: owner,
            ..crate::commands::fixtures::account(true)
        };
        let outcome = run_stop(
            &space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{successor}"),
            successor,
        )
        .await
        .expect("stopping the successor Run succeeds");
        assert_eq!(outcome.result["status"], json!("cancelled"));
        assert!(
            space
                .plane
                .store
                .deferred_wakes()
                .deferred_wake(bot, chat, None)
                .await
                .unwrap()
                .is_none(),
            "a User Stop leaves no pending wake in the lane, including an earlier Run's"
        );
    }

    #[tokio::test]
    async fn stopping_a_queued_successor_keeps_its_live_predecessors_sql_deferred_wake() {
        let (space, owner, _computer, bot, chat, runs) = deferred_wake_fixture(
            "stop-queued-successor-keeps-predecessor-wake",
            &[
                ("predecessor", RunStatus::Running),
                ("successor", RunStatus::Queued),
            ],
        )
        .await;
        let (predecessor, successor) = (runs[0], runs[1]);
        insert_deferred_wake_for(&space, bot, chat, owner, predecessor).await;
        let account = crate::identity::Account {
            id: owner,
            ..crate::commands::fixtures::account(true)
        };
        let outcome = run_stop(
            &space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{successor}"),
            successor,
        )
        .await
        .expect("stopping the queued successor succeeds");
        assert_eq!(outcome.result["status"], json!("cancelled"));
        let wake = space
            .plane
            .store
            .deferred_wakes()
            .deferred_wake(bot, chat, None)
            .await
            .unwrap()
            .expect("the live predecessor's deferred wake stays");
        assert_eq!(
            wake.status,
            neha_record::store::deferred_wake::DeferredWakeStatus::Pending
        );
        {
            let state = space.plane.state.read().unwrap();
            assert_eq!(state.runs[&predecessor].status, RunStatus::Running);
            assert!(!state.runs.contains_key(&successor));
        }
    }

    #[tokio::test]
    async fn stopping_a_live_main_run_keeps_a_coexisting_runs_deferred_wake() {
        for (index, (predecessor_status, target_status)) in [
            (RunStatus::Waiting, RunStatus::Running),
            (RunStatus::Running, RunStatus::Waiting),
        ]
        .into_iter()
        .enumerate()
        {
            let (space, owner, _computer, bot, chat, runs) = deferred_wake_fixture(
                &format!("stop-coexisting-wake-{index}"),
                &[
                    ("predecessor", predecessor_status),
                    ("successor", target_status),
                ],
            )
            .await;
            let (predecessor, target) = (runs[0], runs[1]);
            insert_deferred_wake_for(&space, bot, chat, owner, predecessor).await;
            let account = crate::identity::Account {
                id: owner,
                ..crate::commands::fixtures::account(true)
            };
            run_stop(
                &space.context().runs_env(),
                &account,
                Id::new(),
                format!("stop:{target}"),
                target,
            )
            .await
            .expect("stopping one live main Run succeeds");
            let wake = space
                .plane
                .store
                .deferred_wakes()
                .deferred_wake(bot, chat, None)
                .await
                .unwrap()
                .expect("the coexisting live main Run keeps its deferred wake");
            assert_eq!(
                wake.status,
                neha_record::store::deferred_wake::DeferredWakeStatus::Pending,
                "{predecessor_status:?} predecessor / {target_status:?} target"
            );
            {
                let state = space.plane.state.read().unwrap();
                assert_eq!(state.runs[&predecessor].status, predecessor_status);
                assert!(!state.runs.contains_key(&target));
            }
        }
    }

    #[tokio::test]
    async fn stopping_a_queued_run_keeps_an_earlier_queued_run_in_its_lane() {
        let fixture = threaded_lane_fixture("stop-queued-keeps-earlier").await;
        let running = Id::new();
        let earlier = Id::new();
        let target = Id::new();
        record_lane_runs(
            &fixture.space,
            "stop-queued-keeps-earlier-runs",
            fixture.owner,
            &[
                (running, fixture.bot, fixture.group, fixture.reply_a, true),
                (earlier, fixture.bot, fixture.group, fixture.reply_a2, false),
                (target, fixture.bot, fixture.group, fixture.reply_a2, false),
            ],
        )
        .await;
        let account = crate::identity::Account {
            id: fixture.owner,
            ..crate::commands::fixtures::account(true)
        };
        let outcome = run_stop(
            &fixture.space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{target}"),
            target,
        )
        .await
        .expect("stopping the last queued Run succeeds");
        let ends = stopped_ends(&outcome);
        assert_eq!(
            ends.iter().map(|(run, _, _)| *run).collect::<Vec<_>>(),
            vec![target],
            "only the queued target ends: {ends:?}"
        );
        {
            let state = fixture.space.plane.state.read().unwrap();
            assert_eq!(state.runs[&running].status, RunStatus::Running);
            assert_eq!(
                state.runs[&earlier].status,
                RunStatus::Queued,
                "a Run queued ahead of the target stays queued"
            );
            assert!(!state.runs.contains_key(&target));
        }
    }

    #[tokio::test]
    async fn stopping_a_run_only_cancels_queued_runs_the_caller_may_stop() {
        use neha::record::{Author, EventDraft, EventKind};

        let fixture = threaded_lane_fixture("stop-permission-backlog").await;
        let target = Id::new();
        let alice_behind = Id::new();
        let bob_queued = Id::new();
        let bob_board = Id::new();
        let task = Id::new();
        let mut drafts = lane_run_drafts(
            fixture.alice,
            target,
            fixture.bot,
            fixture.group,
            fixture.reply_a,
            true,
            json!({}),
        );
        drafts.extend(lane_run_drafts(
            fixture.bob,
            bob_queued,
            fixture.bot,
            fixture.group,
            fixture.reply_a2,
            false,
            json!({}),
        ));
        drafts.extend(lane_run_drafts(
            fixture.alice,
            alice_behind,
            fixture.bot,
            fixture.group,
            fixture.reply_a2,
            false,
            json!({}),
        ));
        drafts.push(EventDraft::new(
            EventKind::TaskCreated,
            Author::User(fixture.owner),
            json!({
                "task": task,
                "group": fixture.group,
                "root_message": fixture.thread_a,
                "owner": fixture.bob,
                "state": "ready",
                "tags": [],
                "needs": [],
            }),
        ));
        drafts.extend(lane_run_drafts(
            fixture.bob,
            bob_board,
            fixture.bot,
            fixture.group,
            fixture.reply_a2,
            false,
            json!({"origin": "board_task"}),
        ));
        drafts.push(
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::Bot(fixture.bot),
                json!({
                    "task": task,
                    "state": "claimed",
                    "run": bob_board,
                    "bot": fixture.bot,
                    "by": fixture.bob,
                }),
            )
            .acting(fixture.bob),
        );
        fixture
            .space
            .record(Id::new(), "stop-permission-backlog-runs", drafts, json!({}))
            .await;

        let account = crate::identity::Account {
            id: fixture.alice,
            ..crate::commands::fixtures::account(false)
        };
        let outcome = run_stop(
            &fixture.space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{target}"),
            target,
        )
        .await
        .expect("stopping Alice's own Run succeeds");
        let ends = stopped_ends(&outcome);
        assert_eq!(
            ends.iter().map(|(run, _, _)| *run).collect::<Vec<_>>(),
            vec![target, alice_behind],
            "only Alice's own queued backlog ends: {ends:?}"
        );
        for (run, status, cause) in &ends {
            assert_eq!(status, "cancelled", "{run}");
            assert_eq!(cause.as_deref(), Some("user_stop"), "{run}");
        }
        assert!(
            !outcome.events.iter().any(|event| {
                event.kind == EventKind::TaskStateChanged && event.data["task"] == json!(task)
            }),
            "Alice's Stop never pauses Bob's Board Task"
        );
        {
            let state = fixture.space.plane.state.read().unwrap();
            assert_eq!(state.runs[&bob_queued].status, RunStatus::Queued);
            assert_eq!(state.runs[&bob_board].status, RunStatus::Queued);
            assert!(!state.runs.contains_key(&target));
            assert!(!state.runs.contains_key(&alice_behind));
        }
        let task_view = fixture
            .space
            .plane
            .store
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("Bob's Task stays");
        assert_eq!(task_view.state, neha::record::TaskState::Claimed);
        assert_eq!(task_view.active_run, Some(bob_board));
    }

    #[tokio::test]
    async fn stopping_a_run_refuses_a_backlog_claim_it_cannot_read() {
        use neha::record::{Author, EventDraft, EventKind};

        let fixture = threaded_lane_fixture("stop-unreadable-backlog-claim").await;
        let target = Id::new();
        let bad = Id::new();
        let missing_parent = Id::new();
        let task = Id::new();
        let mut drafts = lane_run_drafts(
            fixture.owner,
            target,
            fixture.bot,
            fixture.group,
            fixture.reply_a,
            true,
            json!({}),
        );
        drafts.push(EventDraft::new(
            EventKind::TaskCreated,
            Author::User(fixture.owner),
            json!({
                "task": task,
                "group": fixture.group,
                "root_message": fixture.thread_a,
                "owner": fixture.owner,
                "state": "ready",
                "tags": [],
                "needs": [],
            }),
        ));
        drafts.extend(lane_run_drafts(
            fixture.owner,
            bad,
            fixture.bot,
            fixture.group,
            fixture.reply_a2,
            false,
            json!({
                "origin": "subagent_delivery",
                "subagent_parent": missing_parent,
            }),
        ));
        drafts.push(
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::Bot(fixture.bot),
                json!({
                    "task": task,
                    "state": "claimed",
                    "run": bad,
                    "bot": fixture.bot,
                    "by": fixture.owner,
                }),
            )
            .acting(fixture.owner),
        );
        fixture
            .space
            .record(
                Id::new(),
                "stop-unreadable-backlog-claim-runs",
                drafts,
                json!({}),
            )
            .await;
        let before = fixture
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
            .len();
        let account = crate::identity::Account {
            id: fixture.owner,
            ..crate::commands::fixtures::account(true)
        };
        let error = run_stop(
            &fixture.space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{target}"),
            target,
        )
        .await
        .err()
        .expect("a backlog claim the record cannot read refuses the stop");
        assert_eq!(error.code(), neha::error::ErrorCode::Unavailable);
        assert_eq!(
            fixture
                .space
                .plane
                .store
                .reader()
                .events_from(Seq::ZERO, 10_000)
                .await
                .unwrap()
                .events
                .len(),
            before,
            "a refused stop records nothing"
        );
        {
            let state = fixture.space.plane.state.read().unwrap();
            assert_eq!(state.runs[&target].status, RunStatus::Running);
            assert_eq!(state.runs[&bad].status, RunStatus::Queued);
        }
        let task_view = fixture
            .space
            .plane
            .store
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("the bound Task stays");
        assert_eq!(task_view.state, neha::record::TaskState::Claimed);
        assert_eq!(task_view.active_run, Some(bad));
    }

    #[tokio::test]
    async fn stopping_a_lane_run_ends_a_queued_main_lane_delivery_once() {
        let fixture = threaded_lane_fixture("stop-dedup-main-lane-delivery").await;
        let target = Id::new();
        let delivery = Id::new();
        let user_run = Id::new();
        let mut drafts = lane_run_drafts(
            fixture.owner,
            target,
            fixture.bot,
            fixture.group,
            fixture.reply_a,
            true,
            json!({}),
        );
        drafts.extend(lane_run_drafts(
            fixture.owner,
            user_run,
            fixture.bot,
            fixture.group,
            fixture.reply_a2,
            false,
            json!({}),
        ));
        drafts.extend(lane_run_drafts(
            fixture.owner,
            delivery,
            fixture.bot,
            fixture.group,
            fixture.reply_a2,
            false,
            json!({
                "origin": "subagent_delivery",
                "subagent_parent": target,
            }),
        ));
        fixture
            .space
            .record(
                Id::new(),
                "stop-dedup-main-lane-delivery-runs",
                drafts,
                json!({}),
            )
            .await;
        let account = crate::identity::Account {
            id: fixture.owner,
            ..crate::commands::fixtures::account(true)
        };
        let outcome = run_stop(
            &fixture.space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{target}"),
            target,
        )
        .await
        .expect("stopping the lane Run succeeds");
        let ends = stopped_ends(&outcome);
        assert_eq!(ends.len(), 3, "every ended Run records one end: {ends:?}");
        let delivery_ends: Vec<_> = ends.iter().filter(|(run, _, _)| *run == delivery).collect();
        assert_eq!(
            delivery_ends.len(),
            1,
            "a queued main-lane delivery ends once, not as both descendant and backlog: {ends:?}"
        );
        assert_eq!(delivery_ends[0].1, "cancelled");
        assert_eq!(
            delivery_ends[0].2, None,
            "the descendant's own end keeps no UserStop cause: {ends:?}"
        );
        for run in [target, user_run] {
            let end = ends
                .iter()
                .find(|(ended, _, _)| *ended == run)
                .expect("the stopped main-lane Run records its end");
            assert_eq!(end.2.as_deref(), Some("user_stop"));
        }
    }

    #[tokio::test]
    async fn stopping_a_lane_while_schema_85_is_not_writable_keeps_the_pre_stop_shape() {
        let fixture = threaded_lane_fixture("stop-paused-not-writable").await;
        let target = Id::new();
        let behind = Id::new();
        record_lane_runs(
            &fixture.space,
            "stop-paused-not-writable-runs",
            fixture.owner,
            &[
                (target, fixture.bot, fixture.group, fixture.reply_a, true),
                (behind, fixture.bot, fixture.group, fixture.reply_a2, false),
            ],
        )
        .await;
        fixture
            .space
            .plane
            .store
            .set_paused_task_writable_for_test(Some(false));
        let account = crate::identity::Account {
            id: fixture.owner,
            ..crate::commands::fixtures::account(true)
        };
        let outcome = run_stop(
            &fixture.space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{target}"),
            target,
        )
        .await
        .expect("stopping the lane Run succeeds");
        let ends = stopped_ends(&outcome);
        assert_eq!(ends.len(), 2, "{ends:?}");
        for (run, status, cause) in &ends {
            assert_eq!(status, "cancelled", "{run}");
            assert_eq!(
                cause, &None,
                "an N-1 reader keeps the pre-stop shape without stop_cause: {run}"
            );
        }
        {
            let state = fixture.space.plane.state.read().unwrap();
            assert!(!state.runs.contains_key(&target));
            assert!(!state.runs.contains_key(&behind));
        }
    }

    #[tokio::test]
    async fn stopping_a_subagent_run_leaves_the_main_lanes_queued_backlog_queued() {
        let fixture = threaded_lane_fixture("stop-subagent-keeps-main-backlog").await;
        let parent = Id::new();
        let subagent = Id::new();
        let child = Id::new();
        let main_queued = Id::new();
        let mut drafts = lane_run_drafts(
            fixture.owner,
            parent,
            fixture.bot,
            fixture.group,
            fixture.reply_a,
            true,
            json!({}),
        );
        drafts.extend(lane_run_drafts(
            fixture.owner,
            main_queued,
            fixture.bot,
            fixture.group,
            fixture.reply_a2,
            false,
            json!({}),
        ));
        drafts.extend(lane_run_drafts(
            fixture.owner,
            child,
            fixture.bot,
            fixture.group,
            fixture.reply_a,
            true,
            json!({
                "origin": "subagent",
                "subagent": subagent,
                "subagent_title": "Research",
                "subagent_parent": parent,
                "input": "Find X",
            }),
        ));
        fixture
            .space
            .record(
                Id::new(),
                "stop-subagent-keeps-main-backlog-runs",
                drafts,
                json!({}),
            )
            .await;
        let account = crate::identity::Account {
            id: fixture.owner,
            ..crate::commands::fixtures::account(true)
        };
        let outcome = run_stop(
            &fixture.space.context().runs_env(),
            &account,
            Id::new(),
            format!("stop:{child}"),
            child,
        )
        .await
        .expect("stopping the Subagent succeeds");
        let ends = stopped_ends(&outcome);
        assert_eq!(
            ends.iter().map(|(run, _, _)| *run).collect::<Vec<_>>(),
            vec![child],
            "stopping a Subagent never touches the main lane: {ends:?}"
        );
        {
            let state = fixture.space.plane.state.read().unwrap();
            assert_eq!(state.runs[&parent].status, RunStatus::Running);
            assert_eq!(state.runs[&main_queued].status, RunStatus::Queued);
            assert!(!state.runs.contains_key(&child));
        }
    }

    /// A repeated Stop on an already-cancelled main Run clears only the wake
    /// that Run itself yielded, never a live predecessor's wake.
    #[tokio::test]
    async fn repeated_stop_of_a_cancelled_run_only_clears_its_own_deferred_wake() {
        use neha::record::{Author, EventDraft, EventKind};

        let (space, owner, computer, bot, chat, runs) = deferred_wake_fixture(
            "repeated-cancelled-stop-wake",
            &[
                ("predecessor", RunStatus::Running),
                ("cancelled", RunStatus::Running),
            ],
        )
        .await;
        let (predecessor, cancelled) = (runs[0], runs[1]);
        space
            .record(
                Id::new(),
                "cancel-successor",
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": cancelled, "status": "cancelled"}),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap();
        worker.set_background_wake_for_test(
            computer,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        );
        worker.set_deferred_wake_for_test(deferred_wake_for(computer, chat, bot, owner, cancelled));
        worker.set_deferred_wake_for_test(deferred_wake_for(
            computer,
            chat,
            bot,
            owner,
            predecessor,
        ));
        let account = crate::identity::Account {
            id: owner,
            ..crate::commands::fixtures::account(true)
        };
        assert_eq!(
            worker.yielded_run_for_conversation(chat, bot, None),
            Some(cancelled)
        );

        for attempt in 0..2 {
            let outcome = run_stop(
                &space.context_with_worker(&worker).runs_env(),
                &account,
                Id::new(),
                format!("repeat-stop:{attempt}"),
                cancelled,
            )
            .await
            .expect("stopping the already-cancelled main run succeeds");
            assert_eq!(outcome.result["status"], json!("cancelled"));
            assert_eq!(
                worker.yielded_run_for_conversation(chat, bot, None),
                Some(predecessor),
                "a repeated Stop must leave the live predecessor's wake intact"
            );
            assert!(
                worker.has_deferred_wakes(computer) && worker.has_background_wake(computer),
                "the live predecessor's wake and background seat stay"
            );
        }
    }

    #[tokio::test]
    async fn queue_state_leaves_a_queued_subagent_out_of_the_main_lane() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let mut run = crate::commands::fixtures::run_view(None);
        run.status = RunStatus::Queued;
        run.subagent = Some(Id::new());
        let state = queue_state(&space.context().runs_env(), &run)
            .await
            .expect("queue state of a queued subagent");
        assert_eq!(state, (None, None));
    }
}
