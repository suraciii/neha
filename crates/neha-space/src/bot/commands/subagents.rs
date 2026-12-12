//! The Subagent command surface: list, show, and stop.

use std::collections::BTreeMap;

use neha::id::Id;
use neha::record::EventDraft;
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use crate::state::{RunStatus, RunView, State};
use crate::store::read::{SubagentQuery, SubagentRun};

use crate::bot::commands::runs::may_stop_run_identity;
use crate::commands::{
    CommandContext, Outcome, append, existing, existing_outcome, json_error, store_error,
};

/// Lists the Subagents in one Conversation.
pub(crate) async fn list(
    context: &CommandContext<'_>,
    account: &Account,
    chat: Id,
) -> Result<Outcome, ApiError> {
    let batch = context
        .store
        .subagent_runs(SubagentQuery {
            chat: Some(chat),
            ..SubagentQuery::default()
        })
        .await
        .map_err(store_error)?;
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if !state.reads_conversation(chat, account.id) {
        return Err(ApiError::not_found("no such Conversation"));
    }
    let mut grouped: BTreeMap<Id, Vec<SubagentRun>> = BTreeMap::new();
    for run in batch.runs {
        if run.chat == chat {
            grouped.entry(run.subagent).or_default().push(run);
        }
    }
    let mut items = Vec::new();
    for (subagent, runs) in grouped.iter().rev() {
        let latest = select_subagent_run(runs).expect("a grouped Subagent has a Run");
        items.push(json!({
            "subagent": subagent,
            "title": latest.title,
            "status": latest.status,
            "runs": runs.len(),
            "can_stop": may_stop_run_identity(
                &state,
                latest.bot,
                latest.chat,
                latest.acting,
                latest.origin,
                state
                    .runs
                    .get(&latest.id)
                    .is_some_and(|run| state.run_is_board_claim(run)),
                account.id,
            )
            .is_ok(),
        }));
    }
    Ok(Outcome {
        committed: None,
        result: json!({"subagents": items}),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Shows one Subagent; a caller who is not its Acting User reads the summary.
pub(crate) async fn show(
    context: &CommandContext<'_>,
    account: &Account,
    subagent: Id,
) -> Result<Outcome, ApiError> {
    let run = latest_subagent(context, account, subagent).await?;
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let acting = run.acting == account.id;
    let output = acting.then_some(run.result.clone()).flatten();
    let error = acting.then_some(run.error.clone()).flatten();
    Ok(Outcome {
        committed: None,
        result: json!({
            "subagent": subagent,
            "title": run.title,
            "status": run.status,
            "acting": run.acting,
            "chat": run.chat,
            "run": run.id,
            "started_at": run.started_at,
            "error": error,
            "steps": run.steps,
            "plan": run.plan,
            "can_stop": may_stop_run_identity(
                &state,
                run.bot,
                run.chat,
                run.acting,
                run.origin,
                state
                    .runs
                    .get(&run.id)
                    .is_some_and(|run| state.run_is_board_claim(run)),
                account.id,
            )
            .is_ok(),
            "output": output,
        }),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Stops the Subagent's active Runs, or reports the end it already has.
pub(crate) async fn stop(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    subagent: Id,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let latest = latest_subagent(context, account, subagent).await?;
    let _gate = context.runs.gate(latest.bot).await;
    let batch = context
        .store
        .subagent_runs(SubagentQuery {
            subagent: Some(subagent),
            active_only: true,
            ..SubagentQuery::default()
        })
        .await
        .map_err(store_error)?;
    let latest = if let Some(active) = select_subagent_run(&batch.runs) {
        active.clone()
    } else {
        latest_subagent(context, account, subagent).await?
    };
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_conversation(latest.chat, account.id) {
            return Err(ApiError::not_found("no such Subagent"));
        }
        may_stop_run_identity(
            &state,
            latest.bot,
            latest.chat,
            latest.acting,
            latest.origin,
            state
                .runs
                .get(&latest.id)
                .is_some_and(|run| state.run_is_board_claim(run)),
            account.id,
        )?;
    }
    let active_ids = batch.runs.iter().map(|run| run.id).collect::<Vec<_>>();
    let (target, stopped) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let runs = active_ids
            .iter()
            .filter_map(|id| state.runs.get(id))
            .filter(|run| run.status.is_active())
            .cloned()
            .collect::<Vec<_>>();
        let stopped = stop_drafts(
            &state,
            subagent,
            latest.bot,
            latest.chat,
            latest.acting,
            &runs,
        );
        (latest, stopped)
    };
    let Some(stopped) = stopped else {
        let result = json!({"subagent": subagent, "status": target.status});
        context
            .store
            .record_command_result(command_id, fingerprint, result.clone())
            .await
            .map_err(store_error)?;
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    };
    let result: serde_json::Value = serde_json::from_str(&stopped.answer).map_err(json_error)?;
    let recorded_fingerprint = fingerprint.clone();
    let stopped_runs = stopped.runs;
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        stopped.drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        let record = existing(context.store, command_id, &recorded_fingerprint)
            .await?
            .ok_or_else(|| ApiError::internal("a replayed stop lost its command"))?;
        return existing_outcome(context.store, command_id, record).await;
    }
    for run in stopped_runs {
        context.runs.release_first_use_for_run(run);
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: vec![target.bot],
        events: appended.events,
    })
}

fn select_subagent_run(runs: &[SubagentRun]) -> Option<&SubagentRun> {
    crate::state::select_subagent_run(runs, |run| run.status, |run| run.seq)
}

async fn latest_subagent(
    context: &CommandContext<'_>,
    account: &Account,
    subagent: Id,
) -> Result<SubagentRun, ApiError> {
    // Query full Subagent rows (not `active_only`) so active turns keep their
    // projected `steps` and `plan` counts while selecting by urgency priority.
    let batch = context
        .store
        .subagent_runs(SubagentQuery {
            subagent: Some(subagent),
            ..SubagentQuery::default()
        })
        .await
        .map_err(store_error)?;
    let run = select_subagent_run(&batch.runs)
        .cloned()
        .ok_or_else(|| ApiError::not_found("no such Subagent"))?;
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if !state.reads_conversation(run.chat, account.id) {
        return Err(ApiError::not_found("no such Subagent"));
    }
    Ok(run)
}

/// The one authoritative draft builder for stopping a Subagent.
///
/// The caller selects active Runs from `proj_runs` (including its Thread
/// anchor) under the Bot gate. This builder only reads their Hot actions, which
/// remain execution state, and ends every selected Run in one transaction.
pub(crate) struct StopDrafts {
    pub(crate) drafts: Vec<EventDraft>,
    pub(crate) answer: String,
    pub(crate) runs: Vec<Id>,
}

pub(crate) fn stop_drafts(
    state: &State,
    subagent: Id,
    bot: Id,
    chat: Id,
    acting: Id,
    selected: &[RunView],
) -> Option<StopDrafts> {
    let mut runs = selected
        .iter()
        .filter(|run| {
            run.subagent == Some(subagent)
                && run.bot == bot
                && run.chat == chat
                && run.acting == acting
                && run.status.is_active()
        })
        .collect::<Vec<_>>();
    runs.sort_by_key(|run| run.seq);
    if runs.is_empty() {
        return None;
    }
    let mut drafts = Vec::new();
    for run in &runs {
        drafts.extend(super::runs::stop_run_drafts(state, run));
    }
    let ids: Vec<Id> = runs.iter().map(|run| run.id).collect();
    let answer = json!({
        "subagent": subagent,
        "status": RunStatus::Cancelled,
        "runs": ids,
    })
    .to_string();
    Some(StopDrafts {
        drafts,
        answer,
        runs: ids,
    })
}

/// Ends every live participant of one Board Task's claim.
///
/// Stopping, failing, or canceling a Board Task must leave no lane of the claim
/// working after the Task settles: the binding Run, every live Subagent the
/// claim spawned, and the delivery Runs that continue it end in the same
/// transaction. A Run outside the claim is never touched, so stopping a Task
/// never stops an ordinary Run of its Thread or another Bot's Run.
pub(crate) fn cancel_claim_subagents(state: &State, task: &crate::state::TaskView) -> Vec<EventDraft> {
    let chain = state.task_chain(task);
    crate::board::cascade_drafts(state, &chain)
}

/// Ends every live participant of the claim one Run binds.
///
/// A Run that is not a Task's `active_run` owns no Task lane, so this returns
/// nothing for a Chat or Group Run: stopping a Chat never stops its Bot's
/// Subagents.
pub(crate) fn cancel_task_subagents(state: &State, run: Id) -> Vec<EventDraft> {
    let Some(task) = state
        .tasks
        .values()
        .find(|task| task.active_run == Some(run))
    else {
        return Vec::new();
    };
    cancel_claim_subagents(state, task)
}
