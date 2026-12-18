//! The one authority for drafts that end a Run early.
//!
//! Stopping a Run from a command, from a Task cascade, or from the Subagent
//! tool builds the same `ActionFinished` and cancelled `RunFinished` drafts.
//! These functions read Hot state and a projected Run view and never lock,
//! admit, or append; the caller holds the Bot's gate through the append.

use std::collections::HashMap;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunStatus};
use serde_json::json;

use neha_record::state::{ApprovalView, RunView, State, StateRef};
use neha_record::store::StoreReader;

/// The one authoritative draft builder for stopping a Subagent.
///
/// The caller selects active Runs from `proj_runs` (including its Thread
/// anchor) under the Bot gate. This builder only reads their Hot actions, which
/// remain execution state, and ends every selected Run in one transaction.
pub struct StopDrafts {
    pub drafts: Vec<EventDraft>,
    pub answer: String,
    pub runs: Vec<Id>,
}

/// Loads pending SQL Approval rows for any `Waiting` Run in `run_ids` that
/// holds an `approval` ID, skipping SQL completely when none do.
pub async fn load_pending_approvals_for_runs(
    reader: &StoreReader,
    state: StateRef<'_>,
    run_ids: &[Id],
) -> Result<HashMap<Id, ApprovalView>, neha_record::store::StoreError> {
    let waiting_runs: Vec<Id> = state
        .read()
        .ok()
        .map(|state| {
            run_ids
                .iter()
                .copied()
                .filter(|run_id| {
                    state.runs.get(run_id).is_some_and(|live| {
                        live.status == RunStatus::Waiting && live.approval.is_some()
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if waiting_runs.is_empty() {
        return Ok(HashMap::new());
    }
    reader.latest_approvals_for_runs(&waiting_runs).await
}

/// Builds an `ApprovalExpired` draft when ending an active Run that is still
/// waiting on an undecided Approval, using a SQL-fetched Approval row when
/// `State::approvals` is cold.
pub fn close_pending_approval_draft_with(
    state: &State,
    run_id: Id,
    approval: Option<&ApprovalView>,
) -> Option<EventDraft> {
    let live = state.runs.get(&run_id)?;
    if live.status != RunStatus::Waiting {
        return None;
    }
    let approval_id = live.approval?;
    let approval = approval
        .filter(|view| view.approval == approval_id)
        .or_else(|| {
            state
                .approvals
                .iter()
                .find(|view| view.approval == approval_id)
        })?;
    if approval.run != run_id || approval.decided.is_some() || approval.expired {
        return None;
    }
    Some(
        EventDraft::new(
            EventKind::ApprovalExpired,
            Author::Bot(approval.bot),
            json!({
                "approval": approval.approval,
                "run": approval.run,
            }),
        )
        .acting(approval.acting),
    )
}

/// Builds an `ApprovalExpired` draft when ending an active Run that is still
/// waiting on an undecided Approval, so the pending card closes atomically in
/// the same commit and leaves `proj_approvals_pending` and hot state.
pub fn close_pending_approval_draft(state: &State, run_id: Id) -> Option<EventDraft> {
    close_pending_approval_draft_with(state, run_id, None)
}

/// Records one Run's stopped end and the Actions it left unfinished, using a
/// SQL-fetched Approval row when `State::approvals` is cold.
pub fn stop_run_drafts_with(
    state: &State,
    run: &RunView,
    approval: Option<&ApprovalView>,
) -> Vec<EventDraft> {
    let mut drafts = Vec::new();
    if let Some(expired) = close_pending_approval_draft_with(state, run.id, approval) {
        drafts.push(expired);
    }
    if let Some(view) = state.runs.get(&run.id) {
        drafts.extend(
            view.actions
                .iter()
                .filter(|action| !action.finished)
                .map(|action| {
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
                    .acting(run.acting)
                }),
        );
    }
    let tainted = run
        .tainted
        .or_else(|| crate::run::auto_review::known_run_tainted(state, run));
    let external_taint = run
        .external_taint
        .or_else(|| crate::run::auto_review::known_run_external_tainted(state, run));
    drafts.push(crate::run::finish_run(
        run.bot,
        run.acting,
        run.id,
        RunStatus::Cancelled,
        None,
        state.run_usage(run.id),
        None,
        tainted,
        external_taint,
        false,
    ));
    drafts
}

/// Records one Run's stopped end and the Actions it left unfinished.
///
/// This is the one draft builder for ending a Run early, so the Run's own
/// subtree and the Subagents its Task owns end the same way.
pub fn stop_run_drafts(state: &State, run: &RunView) -> Vec<EventDraft> {
    stop_run_drafts_with(state, run, None)
}

/// Builds the drafts, answer, and ended Run ids for stopping one Subagent,
/// using SQL-fetched Approvals keyed by `run_id`.
#[allow(clippy::too_many_arguments)]
pub fn stop_drafts_with(
    state: &State,
    subagent: Id,
    bot: Id,
    chat: Id,
    acting: Id,
    selected: &[RunView],
    approvals_by_run: &HashMap<Id, ApprovalView>,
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
        drafts.extend(stop_run_drafts_with(
            state,
            run,
            approvals_by_run.get(&run.id),
        ));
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

/// Builds the drafts, answer, and ended Run ids for stopping one Subagent.
pub fn stop_drafts(
    state: &State,
    subagent: Id,
    bot: Id,
    chat: Id,
    acting: Id,
    selected: &[RunView],
) -> Option<StopDrafts> {
    stop_drafts_with(
        state,
        subagent,
        bot,
        chat,
        acting,
        selected,
        &HashMap::new(),
    )
}
