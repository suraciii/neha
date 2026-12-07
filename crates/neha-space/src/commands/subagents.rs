//! The Subagent command surface: list, show, and stop.

use std::collections::BTreeMap;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde_json::json;

use crate::identity::Account;
use crate::server::ApiError;
use crate::state::{RunStatus, RunView, State};

use super::runs::may_stop_run;
use super::{CommandContext, Outcome, append, existing, existing_outcome, json_error, store_error};

/// Lists the Subagents in one Conversation.
pub(super) fn list(
    context: &CommandContext<'_>,
    account: &Account,
    chat: Id,
) -> Result<Outcome, ApiError> {
    let state = context
        .state
        .read()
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
            "can_stop": may_stop_run(&state, latest, account.id).is_ok(),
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
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let Some(latest) = latest_run(&state, subagent) else {
        return Err(ApiError::not_found("no such Subagent"));
    };
    if !state.reads_conversation(latest.chat, account.id) {
        return Err(ApiError::not_found("no such Subagent"));
    }
    let acting = latest.acting == account.id;
    let output = acting.then_some(latest.result.clone()).flatten();
    let error = acting.then_some(latest.error.clone()).flatten();
    Ok(Outcome {
        committed: None,
        result: json!({
            "subagent": subagent,
            "title": latest.subagent_title,
            "status": latest.status,
            "acting": latest.acting,
            "chat": latest.chat,
            "run": latest.id,
            "started_at": latest.started_at,
            "error": error,
            "steps": latest.steps.len(),
            "plan": latest.plan.len(),
            "can_stop": may_stop_run(&state, &latest, account.id).is_ok(),
            "output": output,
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
            .read()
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
    let (target, stopped) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let target =
            latest_run(&state, subagent).ok_or_else(|| ApiError::not_found("no such Subagent"))?;
        may_stop_run(&state, &target, account.id)?;
        let stopped = stop_drafts(
            &state,
            subagent,
            target.bot,
            target.chat,
            target.acting,
            None,
        );
        (target, stopped)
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
        context.state,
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

/// The one authoritative draft builder for stopping a Subagent.
///
/// It ends every active or queued Run of the Subagent, not just the newest:
/// a `subagent_send` queued behind a stopped Run must not start next. A
/// `thread` scope of `None` covers the whole Conversation; `Some(None)` is the
/// Chat-level anchor and `Some(Some(id))` is one Group Thread.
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
    thread: Option<Option<Id>>,
) -> Option<StopDrafts> {
    let mut runs: Vec<&RunView> = state
        .runs
        .values()
        .filter(|run| {
            run.subagent == Some(subagent)
                && run.bot == bot
                && run.chat == chat
                && run.acting == acting
        })
        .filter(|run| match thread {
            None => true,
            Some(thread) => {
                let anchor = state
                    .messages
                    .iter()
                    .find(|message| message.id == run.message)
                    .and_then(|message| message.thread_id);
                anchor == thread
            }
        })
        .filter(|run| {
            matches!(
                run.status,
                RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
            )
        })
        .collect();
    runs.sort_by_key(|run| run.seq);
    if runs.is_empty() {
        return None;
    }
    let mut drafts = Vec::new();
    for run in &runs {
        for action in run.actions.iter().filter(|action| !action.finished) {
            drafts.push(
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(run.bot),
                    json!({
                        "run": run.id,
                        "step": action.step,
                        "action": action.id,
                        "tool": action.tool,
                        "status": neha::record::ActionStatus::Unknown,
                        "output": "",
                        "truncated": false,
                        "omitted_bytes": 0,
                        "error": null,
                    }),
                )
                .acting(run.acting),
            );
        }
        drafts.push(
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(run.bot),
                json!({
                    "run": run.id,
                    "status": RunStatus::Cancelled,
                    "reply": null,
                    "usage": state.run_usage(run.id),
                    "error": null,
                }),
            )
            .acting(run.acting),
        );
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

fn latest_run(state: &State, subagent: Id) -> Option<RunView> {
    state
        .runs
        .values()
        .filter(|run| run.subagent == Some(subagent))
        .max_by_key(|run| run.seq)
        .cloned()
}
