//! The Subagent command surface: list, show, and stop.

use std::collections::BTreeMap;

use neha::id::Id;
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use neha_bot::run::drafts::{load_pending_approvals_for_runs, stop_drafts_with};
use neha_record_sql::store::read::{SubagentQuery, SubagentRun};

use crate::commands::runs::may_stop_run_identity;
use crate::commands::{
    CommandContext, Outcome, append, existing, existing_outcome, json_error, store_error,
};

/// Lists the Subagents in one Conversation (bounded recent Run scan).
pub(crate) async fn list(
    context: &CommandContext<'_>,
    account: &Account,
    chat: Id,
    limit: Option<usize>,
) -> Result<Outcome, ApiError> {
    if limit == Some(0) {
        return Err(ApiError::invalid_argument("limit must be at least 1"));
    }
    let effective_limit = limit
        .unwrap_or(neha::surface::DEFAULT_SUBAGENT_LIST_LIMIT)
        .min(neha::surface::MAX_SUBAGENT_LIST_LIMIT);
    {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_conversation(chat, account.id) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    let batch = context
        .store()
        .subagent_runs(SubagentQuery {
            chat: Some(chat),
            limit: Some(effective_limit),
            ..SubagentQuery::default()
        })
        .await
        .map_err(store_error)?;
    let mut grouped: BTreeMap<Id, Vec<SubagentRun>> = BTreeMap::new();
    for run in batch.runs {
        if run.chat == chat {
            grouped.entry(run.subagent).or_default().push(run);
        }
    }
    let latest_ids: Vec<Id> = grouped
        .values()
        .filter_map(|runs| select_subagent_run(runs).map(|run| run.id))
        .collect();
    let tasks_by_run: std::collections::HashMap<Id, neha_record::state::TaskView> = context
        .store()
        .reader()
        .tasks_for_active_runs(&latest_ids)
        .await
        .map_err(store_error)?
        .into_iter()
        .filter_map(|task| task.active_run.map(|run| (run, task)))
        .collect();
    let state = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if !state.reads_conversation(chat, account.id) {
        return Err(ApiError::not_found("no such Conversation"));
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
                    .is_some_and(|run| {
                        neha_record::state::State::run_is_board_claim_for_task(
                            run,
                            tasks_by_run.get(&run.id),
                        )
                    }),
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
    let active_task = context
        .store()
        .reader()
        .task_for_active_run(run.id)
        .await
        .map_err(store_error)?;
    let state = context
        .state()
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
                    .is_some_and(|run| {
                        neha_record::state::State::run_is_board_claim_for_task(run, active_task.as_ref())
                    }),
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
    if let Some(record) = existing(context.store(), command_id, &fingerprint).await? {
        return existing_outcome(context.store(), command_id, record).await;
    }
    let latest = latest_subagent(context, account, subagent).await?;
    let _gate = context.runs().gate(latest.bot).await;
    let batch = context
        .store()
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
    let latest_task = context
        .store()
        .reader()
        .task_for_active_run(latest.id)
        .await
        .map_err(store_error)?;
    {
        let state = context
            .state()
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
            state.runs.get(&latest.id).is_some_and(|run| {
                neha_record::state::State::run_is_board_claim_for_task(run, latest_task.as_ref())
            }),
            account.id,
        )?;
    }
    let active_ids = batch.runs.iter().map(|run| run.id).collect::<Vec<_>>();
    let pending_approvals =
        load_pending_approvals_for_runs(&context.store().reader(), context.state(), &active_ids)
            .await
            .map_err(store_error)?;
    let (target, stopped) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let runs = active_ids
            .iter()
            .filter_map(|id| state.runs.get(id))
            .filter(|run| run.status.is_active())
            .cloned()
            .collect::<Vec<_>>();
        let stopped = stop_drafts_with(
            &state,
            subagent,
            latest.bot,
            latest.chat,
            latest.acting,
            &runs,
            &pending_approvals,
        );
        (latest, stopped)
    };
    let Some(stopped) = stopped else {
        let result = json!({"subagent": subagent, "status": target.status});
        context
            .store()
            .record_command_result(command_id, fingerprint, account.id, result.clone())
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
    let appended = append(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        stopped.drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        let record = existing(context.store(), command_id, &recorded_fingerprint)
            .await?
            .ok_or_else(|| ApiError::internal("a replayed stop lost its command"))?;
        return existing_outcome(context.store(), command_id, record).await;
    }
    super::runs::release_ended_executions(context, &appended.events);
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: vec![target.bot],
        events: appended.events,
    })
}

fn select_subagent_run(runs: &[SubagentRun]) -> Option<&SubagentRun> {
    neha_record::state::select_subagent_run(runs, |run| run.status, |run| run.seq)
}

async fn latest_subagent(
    context: &CommandContext<'_>,
    account: &Account,
    subagent: Id,
) -> Result<SubagentRun, ApiError> {
    // Query full Subagent rows (not `active_only`) so active turns keep their
    // projected `steps` and `plan` counts while selecting by urgency priority.
    let batch = context
        .store()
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
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if !state.reads_conversation(run.chat, account.id) {
        return Err(ApiError::not_found("no such Subagent"));
    }
    Ok(run)
}
