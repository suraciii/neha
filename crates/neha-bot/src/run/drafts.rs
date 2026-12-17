//! The one authority for drafts that end a Run early.
//!
//! Stopping a Run from a command, from a Task cascade, or from the Subagent
//! tool builds the same `ActionFinished` and cancelled `RunFinished` drafts.
//! These functions read Hot state and a projected Run view and never lock,
//! admit, or append; the caller holds the Bot's gate through the append.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunStatus};
use serde_json::json;

use neha_record::state::{RunView, State};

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

/// Builds an `ApprovalExpired` draft when ending an active Run that is still
/// waiting on an undecided Approval, so the pending card closes atomically in
/// the same commit and leaves `proj_approvals_pending` and hot state.
pub fn close_pending_approval_draft(state: &State, run_id: Id) -> Option<EventDraft> {
    let live = state.runs.get(&run_id)?;
    if live.status != RunStatus::Waiting {
        return None;
    }
    let approval_id = live.approval?;
    let approval = state
        .approvals
        .iter()
        .find(|approval| approval.approval == approval_id)?;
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

/// Records one Run's stopped end and the Actions it left unfinished.
///
/// This is the one draft builder for ending a Run early, so the Run's own
/// subtree and the Subagents its Task owns end the same way.
pub fn stop_run_drafts(state: &State, run: &RunView) -> Vec<EventDraft> {
    let mut drafts = Vec::new();
    if let Some(expired) = close_pending_approval_draft(state, run.id) {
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

/// Builds the drafts, answer, and ended Run ids for stopping one Subagent.
pub fn stop_drafts(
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
        drafts.extend(stop_run_drafts(state, run));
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
