//! The Subagent command surface: list, show, and stop.

use std::collections::BTreeMap;

use neha::id::Id;
use serde_json::json;

use crate::identity::Account;
use crate::server::ApiError;
use crate::state::{RunStatus, RunView, State};

use super::runs::{may_stop_run, run_stop, stop_end_events};
use super::{CommandContext, Outcome, append, existing, existing_outcome, store_error};

/// Lists the Subagents in one Conversation.
pub(super) fn list(
    context: &CommandContext<'_>,
    account: &Account,
    chat: Id,
) -> Result<Outcome, ApiError> {
    let state = context
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?;
    if !state.reads_conversation(chat, account.id) {
        return Err(ApiError::not_found("no such Conversation"));
    }
    let mut grouped: BTreeMap<Id, Vec<&RunView>> = BTreeMap::new();
    for run in state.runs.values() {
        if run.chat == chat
            && let Some(subagent) = run.subagent
        {
            grouped.entry(subagent).or_default().push(run);
        }
    }
    for runs in grouped.values_mut() {
        runs.sort_by_key(|run| run.seq);
    }
    let mut items = Vec::new();
    for (subagent, runs) in grouped.iter().rev() {
        let latest = runs.last().expect("a grouped Subagent has a Run");
        items.push(json!({
            "subagent": subagent,
            "title": latest.subagent_title,
            "status": latest.status,
            "runs": runs.len(),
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
pub(super) fn show(
    context: &CommandContext<'_>,
    account: &Account,
    subagent: Id,
) -> Result<Outcome, ApiError> {
    let state = context
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?;
    let Some(latest) = latest_run(&state, subagent) else {
        return Err(ApiError::not_found("no such Subagent"));
    };
    if !state.reads_conversation(latest.chat, account.id) {
        return Err(ApiError::not_found("no such Subagent"));
    }
    let output = (latest.acting == account.id).then_some(latest.result.clone());
    Ok(Outcome {
        committed: None,
        result: json!({
            "subagent": subagent,
            "title": latest.subagent_title,
            "status": latest.status,
            "acting": latest.acting,
            "chat": latest.chat,
            "output": output.flatten(),
        }),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Stops the Subagent's active Run, or reports the end it already has.
pub(super) async fn stop(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    subagent: Id,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let latest = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let Some(latest) = latest_run(&state, subagent) else {
            return Err(ApiError::not_found("no such Subagent"));
        };
        if !state.reads_conversation(latest.chat, account.id) {
            return Err(ApiError::not_found("no such Subagent"));
        }
        latest
    };
    let _gate = context.runs.gate(latest.bot).await;
    let target = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let target = stop_target(&state, subagent, latest.bot)
            .ok_or_else(|| ApiError::not_found("no such Subagent"))?;
        may_stop_run(&state, &target, account.id)?;
        target
    };
    if target.status == RunStatus::Running || target.status == RunStatus::Waiting {
        return run_stop(context, account, command_id, fingerprint, target.id).await;
    }
    if target.status == RunStatus::Queued {
        let (drafts, confirmation) = stop_end_events(context, &target)?;
        let result = json!({"subagent": subagent, "status": RunStatus::Cancelled});
        let recorded_fingerprint = fingerprint.clone();
        let appended = append(
            context.store,
            context.state,
            command_id,
            fingerprint,
            drafts,
            Some(result.clone()),
            crate::commands::maybe_settle_legacy_command(
                target.settles_command,
                target.command,
                confirmation,
            ),
        )
        .await?;
        if appended.existing {
            let record = existing(context.store, command_id, &recorded_fingerprint)
                .await?
                .ok_or_else(|| ApiError::internal("a replayed stop lost its command"))?;
            return existing_outcome(context.store, command_id, record).await;
        }
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![target.bot],
            events: appended.events,
        });
    }
    let result = json!({"subagent": subagent, "status": target.status});
    context
        .store
        .record_command_result(command_id, fingerprint, result.clone())
        .await
        .map_err(store_error)?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Chooses the Run a stop ends: active work first, then queued work, then the
/// latest terminal Run.
fn stop_target(state: &State, subagent: Id, bot: Id) -> Option<RunView> {
    let mut runs: Vec<&RunView> = state
        .runs
        .values()
        .filter(|run| run.subagent == Some(subagent) && run.bot == bot)
        .collect();
    runs.sort_by_key(|run| run.seq);
    runs.iter()
        .rev()
        .find(|run| matches!(run.status, RunStatus::Running | RunStatus::Waiting))
        .or_else(|| {
            runs.iter()
                .rev()
                .find(|run| run.status == RunStatus::Queued)
        })
        .or_else(|| runs.last())
        .map(|run| (*run).clone())
}

fn latest_run(state: &State, subagent: Id) -> Option<RunView> {
    state
        .runs
        .values()
        .filter(|run| run.subagent == Some(subagent))
        .max_by_key(|run| run.seq)
        .cloned()
}
