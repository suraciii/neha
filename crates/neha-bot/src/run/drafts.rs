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
/// The caller selects active Runs from `runs` (including its Thread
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
    let approval = approval.filter(|view| view.approval == approval_id)?;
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

/// Builds a `QuestionExpired` draft when ending an active Run that is still
/// waiting on an undecided Question, so the pending card closes atomically in
/// the same commit and leaves the hot Question state.
///
/// A pending Question is resident in Hot state while its Run waits, so this
/// needs no projected read. A Run that waits on an approval instead, or whose
/// Question is already answered, closed, or expired, gets no draft.
pub fn close_pending_question_draft(state: &State, run_id: Id) -> Option<EventDraft> {
    let live = state.runs.get(&run_id)?;
    if live.status != RunStatus::Waiting {
        return None;
    }
    let question = state.question(live.question?)?.clone();
    if question.run != run_id || !question.pending() {
        return None;
    }
    Some(
        EventDraft::new(
            EventKind::QuestionExpired,
            Author::Bot(question.bot),
            json!({
                "question": question.question,
                "run": question.run,
            }),
        )
        .acting(question.acting),
    )
}

/// Records one `ActionFinished` with status `unknown` for every Action the
/// Run started and never finished.
///
/// A stop or a failure can land while an Action runs, and the record must
/// not leave a started Action without a recorded end. The Actions are read
/// from Hot state, which holds the Run's live execution body.
pub fn unfinished_action_drafts(state: &State, run: &RunView) -> Vec<EventDraft> {
    state.runs.get(&run.id).map_or_else(Vec::new, |view| {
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
            })
            .collect()
    })
}

/// Records one Run's stopped end and the Actions it left unfinished, using a
/// SQL-fetched Approval row when `State::approvals` is cold.
pub fn stop_run_drafts_with(
    state: &State,
    run: &RunView,
    approval: Option<&ApprovalView>,
) -> Vec<EventDraft> {
    stop_run_drafts_with_cause(state, run, approval, None)
}

/// Records one Run's stopped end and the Actions it left unfinished, naming
/// why it was stopped when a User stopped it.
pub fn stop_run_drafts_with_cause(
    state: &State,
    run: &RunView,
    approval: Option<&ApprovalView>,
    stop_cause: Option<neha::record::RunStopCause>,
) -> Vec<EventDraft> {
    stop_run_drafts_inner(state, run, approval, stop_cause, None)
}

/// Records one Run's stopped end with taint already resolved from the record.
pub fn stop_run_drafts_with_cause_and_taint(
    state: &State,
    run: &RunView,
    approval: Option<&ApprovalView>,
    stop_cause: Option<neha::record::RunStopCause>,
    taint: neha_record::state::taint::RunTaint,
) -> Vec<EventDraft> {
    stop_run_drafts_inner(state, run, approval, stop_cause, Some(taint))
}

fn stop_run_drafts_inner(
    state: &State,
    run: &RunView,
    approval: Option<&ApprovalView>,
    stop_cause: Option<neha::record::RunStopCause>,
    resolved_taint: Option<neha_record::state::taint::RunTaint>,
) -> Vec<EventDraft> {
    let mut drafts = Vec::new();
    if let Some(expired) = close_pending_approval_draft_with(state, run.id, approval) {
        drafts.push(expired);
    }
    if let Some(expired) = close_pending_question_draft(state, run.id) {
        drafts.push(expired);
    }
    drafts.extend(unfinished_action_drafts(state, run));
    let (tainted, external_taint) = match resolved_taint {
        Some(taint) => (Some(taint.tainted), Some(taint.external)),
        None => {
            let tainted = if run.tainted == Some(true) {
                Some(true)
            } else {
                crate::run::auto_review::known_run_tainted(state, run)
            };
            let external_taint = if run.external_taint == Some(true) {
                Some(true)
            } else {
                crate::run::auto_review::known_run_external_tainted(state, run)
            };
            (tainted, external_taint)
        }
    };
    drafts.push(crate::run::finish_stopped_run(
        run.bot,
        run.acting,
        run.id,
        state.run_usage(run.id),
        tainted,
        external_taint,
        false,
        stop_cause,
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

#[cfg(test)]
mod tests {
    use super::*;
    use neha::seq::Seq;
    use neha_record::state::QuestionView;

    fn waiting_on_question() -> (State, RunView, Id) {
        let run_id = Id::new();
        let question_id = Id::new();
        let run: RunView = serde_json::from_value(json!({
            "id": run_id,
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": "waiting",
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": question_id,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": []
        }))
        .expect("a waiting Run");
        let mut state = State::default();
        state.runs.insert(run_id, run.clone());
        state.questions.insert(
            question_id,
            QuestionView {
                question: question_id,
                message: Id::new(),
                run: run_id,
                chat: run.chat,
                bot: run.bot,
                acting: run.acting,
                step: 1,
                index: 0,
                call: "q1".to_owned(),
                input: neha::record::QuestionInput {
                    text: "Which folder?".to_owned(),
                    options: None,
                    multi: None,
                    fields: None,
                    detail: None,
                },
                decision: None,
                answer: None,
                expired: false,
                closed: false,
                expires_at: None,
                seq: Seq::from_i64(1).expect("a sequence"),
            },
        );
        (state, run, question_id)
    }

    #[test]
    fn stopping_a_run_waiting_on_a_question_expires_it_before_the_end() {
        let (state, run, question_id) = waiting_on_question();
        let drafts = stop_run_drafts_with(&state, &run, None);
        let kinds: Vec<EventKind> = drafts.iter().map(|draft| draft.kind).collect();
        assert_eq!(
            kinds,
            vec![EventKind::QuestionExpired, EventKind::RunFinished]
        );
        assert_eq!(
            drafts[0].data,
            json!({"question": question_id, "run": run.id}),
            "the expiry names the Question and its Run"
        );
        assert!(matches!(drafts[0].author, Author::Bot(bot) if bot == run.bot));
        assert_eq!(drafts[0].acting, Some(run.acting));
    }

    #[test]
    fn an_expired_question_is_not_expired_by_a_stop() {
        let (mut state, run, question_id) = waiting_on_question();
        state
            .questions
            .get_mut(&question_id)
            .expect("the Question")
            .expired = true;
        let drafts = stop_run_drafts_with(&state, &run, None);
        assert!(
            drafts
                .iter()
                .all(|draft| draft.kind != EventKind::QuestionExpired),
            "an already expired Question gets no second expiry"
        );
        assert_eq!(
            drafts.last().map(|draft| draft.kind),
            Some(EventKind::RunFinished)
        );
    }
}
