//! Pure recovery planning for interrupted Runs.
//!
//! The record is authoritative: completed steps replay their Messages and
//! results, an unfinished step resumes at its first call without recorded
//! evidence, and an action that started but never returned is never run twice.
//! Model execution and queue-side writes stay outside this module.

use std::collections::HashMap;

use neha::computer::Picture;
use neha::id::Id;
use neha::record::ActionStatus as RecordedActionStatus;
use neha_loop::{RecordedCall as LoopCall, Resume, call_id};
use serde_json::json;

use crate::error::BotError;
use crate::run::{ContinuePlan, HostedComputerAvailability, McpCatalog, RecoveryPlan};
use neha_record::state::{State, StateCollections as _};
use neha_record::store::ProjectedStore;
use neha_record::store::read::HistorySnapshot;

/// The fixed `error` prefix marking a read-only action the Space closed as
/// unknown at startup after a restart.
pub const RESTART_UNKNOWN_TIER1_MARKER: &str =
    "[Service restarted — read-only action did not return]";

/// The fixed `error` prefix marking a routine mutating action the Space closed
/// as unknown at startup after a restart.
pub const RESTART_UNKNOWN_TIER2_MARKER: &str = "[Service restarted — action result unknown]";

/// The deterministic result text one call skipped by a restart-closed step
/// answers with.
pub const RESTART_SKIPPED_CALL_TEXT: &str = "The Space restarted before this call ran, so it was skipped. Check the current state and call it again if it is still needed.";

/// Returns the deterministic body of a Tier 1 restart-closed action's result.
pub fn restart_unknown_tier1_output(downtime_minutes: Option<u64>) -> String {
    let mut text = "The Space restarted while this read-only action was running. It was not run again; call it again if you still need its result.".to_owned();
    append_downtime(&mut text, downtime_minutes);
    text
}

/// Returns the deterministic body of a Tier 2 restart-closed action's result.
///
/// A `process_start` call gets a leading `process_list` check because
/// background processes survive Space restarts. A downtime over one minute
/// appends the rounded minutes so the Model can judge time-sensitive state.
pub fn restart_unknown_tier2_output(tool: &str, downtime_minutes: Option<u64>) -> String {
    let mut text = String::new();
    if tool == neha_loop::tools::PROCESS_START {
        text.push_str("This was a `process_start` call: call `process_list` first to check whether the process is already running before starting a duplicate.\n");
    }
    text.push_str(
        "The Space restarted while this action was in flight. It was NOT run again, and its result is unknown (it may have completed, partially succeeded, or been interrupted when the connection closed).\nRequired recovery protocol:\n1. Inspect the current state first with read-only checks (for `process_start`, call `process_list` first since background processes survive Space restarts; for shell/files, check target files, `git status`/`git log`, or the resource state) before re-running any side-effecting command.\n2. If inspection confirms the state clearly, continue the task directly without apologizing for the restart.\n3. If an irreversible or external effect (such as pushing, publishing, sending, deleting, or spawning a duplicate long job) is ambiguous and cannot be safely verified, stop and ask the User concisely instead of guessing.",
    );
    append_downtime(&mut text, downtime_minutes);
    text
}

fn append_downtime(text: &mut String, downtime_minutes: Option<u64>) {
    if let Some(minutes) = downtime_minutes.filter(|minutes| *minutes > 0) {
        text.push_str(&format!("\nDowntime: ~{minutes} min."));
    }
}

/// Returns whether an action is an `Unknown` result the Space itself closed at
/// startup because the service restarted.
///
/// A Computer-reported `Unknown` (`lostComputer`) is finished too, but its
/// `error` is not one of the two restart markers, so it stays rejected.
#[must_use]
pub fn is_restart_recovered_unknown(action: &neha_record::state::ActionView) -> bool {
    action.status == RecordedActionStatus::Unknown
        && action.finished
        && action.error.as_deref().is_some_and(|error| {
            error.starts_with(RESTART_UNKNOWN_TIER1_MARKER)
                || error.starts_with(RESTART_UNKNOWN_TIER2_MARKER)
        })
}

/// Counts the restart-closed actions one Run already carries, as
/// `(tier1, tier2)`.
#[must_use]
pub fn restart_recovered_counts(actions: &[neha_record::state::ActionView]) -> (usize, usize) {
    let mut tier1 = 0;
    let mut tier2 = 0;
    for action in actions {
        if !is_restart_recovered_unknown(action) {
            continue;
        }
        if action
            .error
            .as_deref()
            .is_some_and(|error| error.starts_with(RESTART_UNKNOWN_TIER2_MARKER))
        {
            tier2 += 1;
        } else {
            tier1 += 1;
        }
    }
    (tier1, tier2)
}

/// The record closure for one step whose last started action never returned.
///
/// The caller writes the action's `ActionFinished(Unknown)` and this step's
/// `RunStep` in one append, so the completed step replays with every call
/// answered and the same Run continues at the next step.
#[derive(Clone, Debug)]
pub struct RestartStepClosure {
    /// The step being closed.
    pub step: u32,
    /// How many calls the step's reply requested.
    pub tool_calls: u32,
    /// The usage the reply reported.
    pub usage: Option<neha::usage::Usage>,
    /// The web activities the reply recorded.
    pub web_activities: Vec<neha::model::WebActivityRecord>,
    /// Every call the closed step did not run, with its result text.
    pub skipped: Vec<neha::record::SkippedCall>,
    /// The action that never returned.
    pub action: neha_record::state::ActionView,
    /// The action's position among the step's calls, from zero.
    pub action_position: u32,
}

/// Plans the closure of the current unfinished step when its last started
/// action never returned and every earlier call has recorded evidence.
///
/// Returns `None` when the record does not line up exactly (a missing reply,
/// a call without its result, an action after the unfinished one, or a wait
/// skip that names a later call). The caller then leaves the Run on the
/// existing recovery path, which fails it closed.
#[must_use]
pub fn plan_restart_step_closure(
    state: &State,
    run: &neha_record::state::RunView,
    run_approvals: &[neha_record::state::ApprovalView],
    mcp: &McpCatalog,
) -> Option<RestartStepClosure> {
    let next_step = run.steps.last().map_or(1, |step| step.index + 1);
    let mut unfinished = run.actions.iter().filter(|action| !action.finished);
    let action = unfinished.next()?;
    if unfinished.next().is_some() || action.step != next_step {
        return None;
    }
    if action.status != RecordedActionStatus::Unknown {
        return None;
    }
    let actions: Vec<&neha_record::state::ActionView> = run
        .actions
        .iter()
        .filter(|candidate| candidate.step == next_step)
        .collect();
    if actions.last().is_none_or(|last| last.id != action.id) {
        return None;
    }
    if run
        .actions
        .iter()
        .any(|candidate| candidate.step > next_step)
    {
        return None;
    }
    let reply = state
        .run_replies(run.id)
        .iter()
        .find(|reply| reply.step == next_step)?;
    if reply.calls.is_empty() {
        return None;
    }
    let existing_skips = state.wait_skips.get(&run.id).cloned().unwrap_or_default();
    let mut skip_used = vec![false; existing_skips.len()];
    let mut action_iter = actions.iter();
    let mut action_position = None;
    for (index, call) in reply.calls.iter().enumerate() {
        let position = u32::try_from(index).ok()?;
        if let Some(skip_index) = skip_used.iter().enumerate().find_map(|(skip_index, used)| {
            (!*used && existing_skips[skip_index].answers(position, &call.call))
                .then_some(skip_index)
        }) {
            skip_used[skip_index] = true;
            continue;
        }
        if is_memory_call(call) {
            let historical = call.refused.is_some()
                && action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(run_approvals, action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
            if historical {
                action_iter.next();
                continue;
            }
            state.memory_answer(run.id, next_step, &call.call)?;
            continue;
        }
        if is_plan_call(call) {
            if call.refused.is_some() {
                let historical = action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(run_approvals, action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
                if historical {
                    action_iter.next();
                }
                continue;
            }
            if state.plan_write(run.id, next_step, &call.call).is_none()
                && state.memory_answer(run.id, next_step, &call.call).is_none()
            {
                return None;
            }
            continue;
        }
        if is_vault_call(call) {
            if call.refused.is_some() {
                let historical = action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(run_approvals, action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
                if historical {
                    action_iter.next();
                }
                continue;
            }
            state.vault_answer(run.id, next_step, &call.call)?;
            continue;
        }
        if is_question_call(call) {
            if call.refused.is_some() {
                let historical = action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(run_approvals, action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
                if historical {
                    action_iter.next();
                }
                continue;
            }
            question_answer(state, None, run.id, next_step, &call.call)?;
            continue;
        }
        if is_subagent_call(call) {
            if call.refused.is_some() {
                continue;
            }
            state.subagent_answer(&(run.id, next_step, call.call.clone()))?;
            continue;
        }
        if is_load_tools_call(call) {
            let historical = call.refused.is_some()
                && action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(run_approvals, action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
            if historical {
                action_iter.next();
                continue;
            }
            state.memory_answer(run.id, next_step, &call.call)?;
            continue;
        }
        let next_action = action_iter.next()?;
        if !call_matches_action(run_approvals, next_action, call, mcp) {
            return None;
        }
        if next_action.id == action.id {
            if call.refused.is_some() || !action_iter.as_slice().is_empty() {
                return None;
            }
            action_position = Some(position);
            break;
        }
        if call.refused.is_some()
            && !(next_action.finished && next_action.status == RecordedActionStatus::Failed)
        {
            return None;
        }
        if !next_action.finished || next_action.status == RecordedActionStatus::Unknown {
            return None;
        }
    }
    let action_position = action_position?;
    if skip_used.iter().any(|used| !used) {
        return None;
    }
    let mut skipped = existing_skips;
    for (index, call) in reply.calls.iter().enumerate() {
        let position = u32::try_from(index).ok()?;
        if position <= action_position {
            continue;
        }
        if call.call.trim().is_empty() {
            return None;
        }
        skipped.push(neha::record::SkippedCall {
            call: call.call.clone(),
            text: RESTART_SKIPPED_CALL_TEXT.to_owned(),
            index: Some(position),
        });
    }
    Some(RestartStepClosure {
        step: next_step,
        tool_calls: u32::try_from(reply.calls.len()).ok()?,
        usage: reply.usage,
        web_activities: reply.web_activities.clone(),
        skipped,
        action: action.clone(),
        action_position,
    })
}

/// The caller-built, read-only inputs one recovery plan replays.
pub struct RecoveryInput<'a> {
    /// The Chat history projected from the same SQL snapshot as recovery's
    /// steer Messages and Subagent results.
    pub history: Vec<neha_loop::Message>,
    /// The record cursor of every Chat-history entry in `history`.
    pub history_cursors: Vec<crate::run::HistoryCursor>,
    pub snapshot: HistorySnapshot,
    /// The catalog used to name recorded server calls.
    pub mcp: &'a McpCatalog,
}

/// Returns whether a recorded call runs a Record tool.
///
/// A Record call is a record operation, not an action: the record keeps the
/// entry it wrote or the answer it read and none of the started or finished
/// action events. A server's tool may share a built-in name, and the record
/// keeps its server, so only a call with no server is the loop's own.
pub fn is_memory_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_memory(&call.tool)
}

/// Returns whether a recorded call writes the run's plan.
///
/// A plan write is a record operation, not an action: the record keeps the
/// list it wrote and none of the started or finished action events. A
/// server's tool may share a built-in name, and the record keeps its server,
/// so only a call with no server is the loop's own.
pub fn is_plan_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_plan(&call.tool)
}

/// Returns whether a recorded call runs a Vault tool.
///
/// A Vault call is a record operation by the Space, not an action: the record
/// keeps its answer and none of the started or finished action events. A
/// server's tool may share a built-in name, and the record keeps its server,
/// so only a call with no server is the loop's own.
fn is_vault_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_credential(&call.tool)
}

/// Returns whether a recorded call asks the User a Question.
fn is_question_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_question(&call.tool)
}
/// Returns whether a recorded call loads tool schemas, under either name.
fn is_load_tools_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_load_tools(&call.tool)
}
/// Returns whether a recorded call manages the Conversation's Subagents.
fn is_subagent_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_subagent(&call.tool)
}

/// Returns whether one recorded call lists the Subagents without an effect.
fn is_subagent_list(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && call.tool == neha_loop::tools::SUBAGENT_LIST
}

/// Returns the answer the Model reads for one replayed Subagent call.
///
/// A spawn is derived from the child Run the deterministic name finds. A list
/// or stop is safe to answer from the projection again: the list is read-only
/// and a stop is idempotent.
fn replayed_subagent_answer(
    state: &State,
    snapshot: &HistorySnapshot,
    run: Id,
    step: u32,
    call: &neha::record::RecordedCall,
) -> Result<String, String> {
    if let Some(answer) = state.subagent_answer(&(run, step, call.call.clone())) {
        return Ok(answer.clone());
    }
    if let Some(refusal) = &call.refused {
        return Ok(refusal.clone());
    }
    let request = match neha_loop::tools::parse(&call.tool, &call.arguments.to_string()) {
        Ok(neha_loop::tools::Call::Subagent(request)) => request,
        Ok(_) => return Err(format!("step {step} is not a Subagent call")),
        Err(refusal) => return Ok(refusal),
    };
    let Some(parent) = snapshot.run(run) else {
        return Err(format!("step {step} belongs to a Run the record lost"));
    };
    Ok(match request {
        neha_loop::tools::SubagentCall::Spawn { .. } => {
            let child = super::journal::subagent_run_id(run, step, &call.call);
            match snapshot.run(child) {
                Some(view) => json!({
                    "subagent": view.subagent,
                    "status": view.status,
                })
                .to_string(),
                None => "The Subagent was not recorded.".to_owned(),
            }
        }
        neha_loop::tools::SubagentCall::List { subagent } => {
            super::journal::snapshot_subagent_list_answer(
                snapshot,
                parent.bot,
                parent.chat,
                parent.acting,
                run,
                subagent,
            )
        }
        neha_loop::tools::SubagentCall::Stop { subagent } => {
            match super::journal::snapshot_subagent_latest_run(
                snapshot,
                parent.bot,
                parent.chat,
                parent.acting,
                run,
                subagent,
            ) {
                Some(view) => json!({
                    "subagent": subagent,
                    "status": view.status,
                })
                .to_string(),
                None => json!({
                    "subagent": subagent,
                    "status": "not found",
                })
                .to_string(),
            }
        }
        neha_loop::tools::SubagentCall::Send { subagent, .. } => {
            let child = super::journal::subagent_run_id(run, step, &call.call);
            match snapshot.run(child) {
                Some(view) => json!({
                    "subagent": subagent,
                    "status": view.status,
                })
                .to_string(),
                None => json!({
                    "subagent": subagent,
                    "status": "not sent",
                })
                .to_string(),
            }
        }
    })
}

/// Whether one in-flight Subagent call already has its evidence in the record.
///
/// A spawn, send, or stop has its effect once the child Run (or, for a stop,
/// the child's terminal status) is recorded. A list has no effect: its only
/// evidence is its `neha.subagent.answered` answer. Without one the resumed
/// step runs the list again, which records the answer the taint check needs,
/// instead of replaying a snapshot answer the Model alone would see.
fn subagent_call_finished(
    state: &State,
    snapshot: &HistorySnapshot,
    run: Id,
    step: u32,
    call: &neha::record::RecordedCall,
) -> bool {
    if state
        .subagent_answer(&(run, step, call.call.clone()))
        .is_some()
    {
        return true;
    }
    if call.refused.is_some() {
        return true;
    }
    let Ok(neha_loop::tools::Call::Subagent(request)) =
        neha_loop::tools::parse(&call.tool, &call.arguments.to_string())
    else {
        return true;
    };
    let Some(parent) = snapshot.run(run) else {
        return true;
    };
    match request {
        neha_loop::tools::SubagentCall::Spawn { .. } => snapshot
            .run(super::journal::subagent_run_id(run, step, &call.call))
            .is_some(),
        neha_loop::tools::SubagentCall::List { .. } => false,
        neha_loop::tools::SubagentCall::Stop { subagent } => {
            super::journal::snapshot_subagent_latest_run(
                snapshot,
                parent.bot,
                parent.chat,
                parent.acting,
                run,
                subagent,
            )
            .is_some_and(|view| view.status.is_terminal())
        }
        neha_loop::tools::SubagentCall::Send { .. } => snapshot
            .run(super::journal::subagent_run_id(run, step, &call.call))
            .is_some(),
    }
}

/// Returns the answer the Model reads for one replayed plan call.
///
/// A successful plan call's answer is derived from the list the record keeps.
/// A refused call recorded no plan; the record keeps its refusal as a memory
/// answer, or, in an older record, in the reply's refusal field.
fn replayed_plan_answer(
    state: &State,
    run: Id,
    step: u32,
    call: &neha::record::RecordedCall,
) -> Result<String, String> {
    if let Some(entries) = state.plan_write(run, step, &call.call) {
        return Ok(neha_loop::tools::plan_output(entries));
    }
    if let Some(answer) = state.memory_answer(run, step, &call.call) {
        return Ok(answer.to_owned());
    }

    call.refused
        .clone()
        .ok_or_else(|| format!("step {step} lost the plan of a call"))
}

/// The text the Model reads for a Record call whose answer a record written
/// before `neha.memory.answered` does not keep.
///
/// The record now keeps every Record tool answer; this stand-in only covers
/// an old record, so a replay stays possible without inventing a result.
pub const REPLAYED_MEMORY_RESULT: &str =
    "the memory tool ran; its result is not kept in the record";

/// Returns the answer the Model reads for one replayed Record call.
///
/// The record keeps the exact answer; a record written before the answer event
/// existed falls back to the refusal it kept in the reply, and only then to
/// [`REPLAYED_MEMORY_RESULT`].
fn replayed_memory_answer(
    state: &State,
    run: Id,
    step: u32,
    call: &neha::record::RecordedCall,
) -> String {
    state
        .memory_answer(run, step, &call.call)
        .map(str::to_owned)
        .or_else(|| call.refused.clone())
        .unwrap_or_else(|| REPLAYED_MEMORY_RESULT.to_owned())
}

/// The text the Model reads for a Vault call whose answer the record does not
/// keep.
///
/// The record now keeps every Vault tool answer; this stand-in only covers a
/// record written before `neha.vault.answered` existed, so a replay stays
/// possible without inventing a result.
const REPLAYED_VAULT_RESULT: &str = "the Vault tool ran; its result is not kept in the record";

/// Returns the answer the Model reads for one replayed Vault call.
///
/// The record keeps the exact answer; a record written before the answer event
/// existed falls back to the refusal it kept in the reply, and only then to
/// [`REPLAYED_VAULT_RESULT`].
fn replayed_vault_answer(
    state: &State,
    run: Id,
    step: u32,
    call: &neha::record::RecordedCall,
) -> String {
    state
        .vault_answer(run, step, &call.call)
        .map(str::to_owned)
        .or_else(|| call.refused.clone())
        .unwrap_or_else(|| REPLAYED_VAULT_RESULT.to_owned())
}

/// Returns the answer the Model reads for one replayed Question call.
fn replayed_question_answer(
    state: &State,
    snapshot: Option<&HistorySnapshot>,
    run: Id,
    step: u32,
    call: &neha::record::RecordedCall,
) -> String {
    question_answer(state, snapshot, run, step, &call.call)
        .or_else(|| call.refused.clone())
        .unwrap_or_else(|| "the Question has no recorded answer".to_owned())
}

fn question_answer(
    state: &State,
    snapshot: Option<&HistorySnapshot>,
    run: Id,
    step: u32,
    call: &str,
) -> Option<String> {
    state.question_answer_with(run, step, call, |answer, _chat| {
        snapshot.and_then(|snap| snap.message(answer).map(|message| snap.model_text(message)))
    })
}

/// Whether a recovered final reply may finish without a Message.
///
/// Recovery reads the same permission as live completion: a Handoff with no
/// newer steer, or an unaddressed silent-eligible Run that took no visible
/// Action and received no explicit steer. A Run that must answer cannot end
/// silently on an empty reply, so the recovery planner reports it instead of
/// recording a silent success.
pub fn allows_silent(state: &State, run: &neha_record::state::RunView) -> bool {
    state.view_may_end_silently(run)
}

/// Whether one never-returned action can be checked from a file.
///
/// Only a Computer write has an effect the Space can check from outside; a
/// server's tool or a skill's script has no file the Space may trust. A write
/// on a granted Computer ran somewhere the Run's Home runtime cannot look:
/// checking it would read a same-named file on another machine, so only a
/// write on the Home Computer is verified, and a granted one keeps the
/// unknown result instead.
pub fn a_write_can_be_verified(action: &neha_record::state::ActionView) -> bool {
    action.tool == neha_loop::tools::WRITE_FILE
        && action.server.is_none()
        && action.skill.is_none()
        && action.computer.is_none()
        && action
            .arguments
            .get("append")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
}

/// Appends one completed step's assistant Message and tool results to a replay.
#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::too_many_arguments)]
pub fn append_replay(
    state: &neha_record::state::ReplayState,
    snapshot: &HistorySnapshot,
    run: Id,
    history: &mut Vec<neha_loop::Message>,
    step: u32,
    reply: &neha::record::RunReply,
    actions: &[&neha_record::state::ActionView],
    skipped: &[neha::record::SkippedCall],
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<(), String> {
    let run_approvals = replay_run_approvals(state, run);
    append_replay_with(
        state.hot(),
        &run_approvals,
        snapshot,
        run,
        history,
        step,
        reply,
        actions,
        skipped,
        mcp,
        pictures,
    )
}

/// Appends one completed step's assistant Message and tool results to a replay,
/// using SQL-loaded Approval rows for `run` instead of Hot `State::approvals`.
#[allow(clippy::too_many_arguments)]
pub fn append_replay_with(
    state: &State,
    run_approvals: &[neha_record::state::ApprovalView],
    snapshot: &HistorySnapshot,
    run: Id,
    history: &mut Vec<neha_loop::Message>,
    step: u32,
    reply: &neha::record::RunReply,
    actions: &[&neha_record::state::ActionView],
    skipped: &[neha::record::SkippedCall],
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<(), String> {
    append_steers(state, snapshot, run, history, step, &reply.consumed_steers)?;
    append_deliveries(snapshot, step, history, &reply.consumed_deliveries)?;
    history.push(neha_loop::Message::assistant_with_calls(
        reply.content.clone(),
        reply
            .calls
            .iter()
            .map(|call| neha_loop::ToolCall {
                id: call.call.clone(),
                name: recorded_model_name(mcp, call),
                arguments: call.arguments.to_string(),
            })
            .collect(),
    ));
    append_results(
        state,
        run_approvals,
        snapshot,
        run,
        history,
        step,
        &reply.calls,
        actions,
        skipped,
        mcp,
        pictures,
    )
}

/// Appends the steered Messages one reply consumed, in the order it read them.
///
/// The record keeps the Message and the reply names it, so a replay rebuilds
/// the User turns the Model saw instead of guessing them from the Chat's later
/// history.
fn append_steers(
    state: &State,
    snapshot: &HistorySnapshot,
    run: Id,
    history: &mut Vec<neha_loop::Message>,
    step: u32,
    consumed: &[Id],
) -> Result<(), String> {
    if consumed.is_empty() {
        return Ok(());
    }
    let steered = state
        .run_steers
        .get(&run)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for message in consumed {
        if !steered.contains(message) {
            return Err(format!(
                "step {step} consumed a Message that never steered its Run"
            ));
        }
        let view = snapshot
            .message(*message)
            .ok_or_else(|| format!("step {step} consumed a Message the record lost"))?;
        history.push(neha_loop::Message::user(crate::run::snapshot_message_text(
            snapshot, state, view,
        )));
    }
    Ok(())
}

/// Appends the finished Subagent results one reply consumed.
fn append_deliveries(
    snapshot: &HistorySnapshot,
    step: u32,
    history: &mut Vec<neha_loop::Message>,
    consumed: &[Id],
) -> Result<(), String> {
    for child in consumed {
        let view = snapshot
            .run(*child)
            .ok_or_else(|| format!("step {step} consumed a Subagent the record lost"))?;
        history.push(neha_loop::Message::user(super::prompt::delivery_text(view)));
    }
    Ok(())
}

/// Appends the results of a step's calls the resumed step replays.
///
/// The calls are the prefix the resumed step does not run again: a Computer
/// action's result is the one the record gives back, and a memory, plan, or
/// Vault call's answer is the one it recorded.
#[allow(clippy::too_many_arguments)]
fn append_results(
    state: &State,
    run_approvals: &[neha_record::state::ApprovalView],
    snapshot: &HistorySnapshot,
    run: Id,
    history: &mut Vec<neha_loop::Message>,
    step: u32,
    calls: &[neha::record::RecordedCall],
    actions: &[&neha_record::state::ActionView],
    skipped: &[neha::record::SkippedCall],
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<(), String> {
    let results = step_results(
        state,
        run_approvals,
        snapshot,
        run,
        step,
        calls,
        actions,
        skipped,
        mcp,
        pictures,
    )?;
    for (index, call) in calls.iter().enumerate() {
        history.push(neha_loop::Message::tool_result_with_picture(
            call_id(&call.call, step, index),
            results[index].text.clone(),
            results[index].picture.clone(),
        ));
    }
    Ok(())
}

/// The text and picture the Model read for one recorded call.
#[derive(Debug)]
pub struct RecordedCallResult {
    /// The text the Model read.
    pub text: String,
    /// The picture the Model read with it, when the caller loaded one.
    pub picture: Option<Picture>,
    /// Whether the action made a picture, even when none is loaded.
    pub image: bool,
}

/// Returns the original result of one recorded tool call in a Run.
///
/// The mapping is the one a resume uses: the calls of each recorded reply are
/// replayed in order, a record operation answers from its recorded event, and
/// an action answers from its result. Only the calls before the requested one
/// need evidence, so a call this step has not reached yet does not hide an
/// earlier result. A call the record does not hold yields `None`.
#[cfg(any(test, feature = "test-support"))]
pub fn recorded_call_result(
    state: &neha_record::state::ReplayState,
    run: Id,
    mcp: &McpCatalog,
    call: &str,
) -> Result<Option<RecordedCallResult>, String> {
    let run_approvals = replay_run_approvals(state, run);
    recorded_call_result_with(state.hot(), &run_approvals, run, mcp, call)
}

/// Returns the original result of one recorded tool call in a Run, using
/// SQL-loaded Approval rows for `run` instead of Hot `State::approvals`.
pub fn recorded_call_result_with(
    state: &State,
    run_approvals: &[neha_record::state::ApprovalView],
    run: Id,
    mcp: &McpCatalog,
    call: &str,
) -> Result<Option<RecordedCallResult>, String> {
    let Some(view) = state.runs.get(&run) else {
        return Ok(None);
    };
    let pictures = HashMap::new();
    // The latest reply that names the call wins: a resumed Run may keep the
    // same identifier across steps, and the later one is what the Model read.
    for reply in state.run_replies(run).iter().rev() {
        let Some(wanted) = reply
            .calls
            .iter()
            .position(|recorded| recorded.call == call)
        else {
            continue;
        };
        let actions: Vec<&neha_record::state::ActionView> = view
            .actions
            .iter()
            .filter(|action| action.step == reply.step)
            .collect();
        let active_step = view.steps.last().map_or(1, |step| step.index + 1);
        let skipped = view
            .steps
            .iter()
            .find(|step| step.index == reply.step)
            .map(|step| step.skipped.as_slice())
            .unwrap_or_else(|| {
                if reply.step == active_step {
                    state
                        .wait_skips
                        .get(&run)
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                } else {
                    &[]
                }
            });
        let mut action_iter = actions.iter();
        let mut skip_list: Vec<&neha::record::SkippedCall> = skipped.iter().collect();
        for (index, recorded) in reply.calls.iter().enumerate() {
            let position = u32::try_from(index).unwrap_or(u32::MAX);
            let result = call_result(
                state,
                run_approvals,
                None,
                run,
                reply.step,
                position,
                recorded,
                &mut action_iter,
                &mut skip_list,
                mcp,
                &pictures,
                true,
            )?;
            if index == wanted {
                return Ok(result);
            }
            if result.is_none() {
                // The step has not reached the requested call's evidence.
                return Ok(None);
            }
        }
    }
    Ok(None)
}

/// Replays one step's calls into the result the Model read for each.
#[allow(clippy::too_many_arguments)]
fn step_results(
    state: &State,
    run_approvals: &[neha_record::state::ApprovalView],
    snapshot: &HistorySnapshot,
    run: Id,
    step: u32,
    calls: &[neha::record::RecordedCall],
    actions: &[&neha_record::state::ActionView],
    skipped: &[neha::record::SkippedCall],
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<Vec<RecordedCallResult>, String> {
    let mut results = Vec::with_capacity(calls.len());
    let mut actions = actions.iter();
    let mut skipped: Vec<&neha::record::SkippedCall> = skipped.iter().collect();
    for (index, call) in calls.iter().enumerate() {
        let position = u32::try_from(index).unwrap_or(u32::MAX);
        let Some(result) = call_result(
            state,
            run_approvals,
            Some(snapshot),
            run,
            step,
            position,
            call,
            &mut actions,
            &mut skipped,
            mcp,
            pictures,
            false,
        )?
        else {
            return Err(format!("step {step} lost the result of a call"));
        };
        results.push(result);
    }
    if actions.next().is_some() {
        return Err(format!("step {step} has more results than calls"));
    }
    if let Some(skip) = skipped.first() {
        return Err(format!(
            "step {step} skipped a call it did not request: {}",
            skip.call
        ));
    }
    Ok(results)
}

/// Returns the result one recorded call produced, and consumes its evidence.
///
/// `probe` asks for one earlier call while its step may still be running, so
/// a call without evidence yields `None` instead of the replay stand-ins.
#[allow(clippy::too_many_arguments)]
fn call_result(
    state: &State,
    run_approvals: &[neha_record::state::ApprovalView],
    snapshot: Option<&HistorySnapshot>,
    run: Id,
    step: u32,
    position: u32,
    call: &neha::record::RecordedCall,
    actions: &mut std::slice::Iter<'_, &neha_record::state::ActionView>,
    skipped: &mut Vec<&neha::record::SkippedCall>,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
    probe: bool,
) -> Result<Option<RecordedCallResult>, String> {
    // A call the resumed step recorded as skipped never ran: the Model read
    // the skip text, and the step's action list does not name it. The skip
    // answers the call at its position, so duplicate call identifiers cannot
    // pair one skip with another call.
    if let Some(at) = skipped
        .iter()
        .position(|skip| skip.answers(position, &call.call))
    {
        let skip = skipped.remove(at);

        return Ok(Some(RecordedCallResult {
            text: skip.text.clone(),
            picture: None,
            image: false,
        }));
    }
    if is_memory_call(call) {
        // A memory call from before the tool existed ran as an unknown
        // Computer action: the record keeps its refusal and the failed Action
        // the loop started. Consume that action so the step's results still
        // line up; the answer stays the failure.
        if let Some(text) = historical_refusal(run_approvals, call, actions, mcp) {
            return Ok(Some(text));
        }
        let answer = state
            .memory_answer(run, step, &call.call)
            .map(str::to_owned)
            .or_else(|| call.refused.clone());
        if probe {
            return Ok(answer.map(|text| RecordedCallResult {
                text,
                picture: None,
                image: false,
            }));
        }

        let _ = answer;
        return Ok(Some(RecordedCallResult {
            text: replayed_memory_answer(state, run, step, call),
            picture: None,
            image: false,
        }));
    }
    if is_plan_call(call) {
        if let Some(text) = historical_refusal(run_approvals, call, actions, mcp) {
            return Ok(Some(text));
        }
        let answer = state
            .plan_write(run, step, &call.call)
            .map(neha_loop::tools::plan_output)
            .or_else(|| {
                state
                    .memory_answer(run, step, &call.call)
                    .map(str::to_owned)
            });
        let answer = match answer {
            Some(entries) => Some(entries),
            None => call.refused.clone(),
        };
        if probe {
            return Ok(answer.map(|text| RecordedCallResult {
                text,
                picture: None,
                image: false,
            }));
        }
        let _ = answer;
        return Ok(Some(RecordedCallResult {
            text: replayed_plan_answer(state, run, step, call)?,
            picture: None,
            image: false,
        }));
    }
    // A Vault call that finished has its recorded answer; a call without one
    // is the call the resumed step continues at.
    if is_vault_call(call) {
        if let Some(text) = historical_refusal(run_approvals, call, actions, mcp) {
            return Ok(Some(text));
        }
        let answer = state
            .vault_answer(run, step, &call.call)
            .map(str::to_owned)
            .or_else(|| call.refused.clone());
        if probe {
            return Ok(answer.map(|text| RecordedCallResult {
                text,
                picture: None,
                image: false,
            }));
        }

        let _ = answer;
        return Ok(Some(RecordedCallResult {
            text: replayed_vault_answer(state, run, step, call),
            picture: None,
            image: false,
        }));
    }
    if is_question_call(call) {
        if let Some(text) = historical_refusal(run_approvals, call, actions, mcp) {
            return Ok(Some(text));
        }
        let answer = question_answer(state, snapshot, run, step, &call.call)
            .or_else(|| call.refused.clone());
        if probe {
            return Ok(answer.map(|text| RecordedCallResult {
                text,
                picture: None,
                image: false,
            }));
        }

        let _ = answer;
        return Ok(Some(RecordedCallResult {
            text: replayed_question_answer(state, snapshot, run, step, call),
            picture: None,
            image: false,
        }));
    }
    if is_subagent_call(call) {
        if let Some(text) = historical_refusal(run_approvals, call, actions, mcp) {
            return Ok(Some(text));
        }
        let answer = state
            .subagent_answer(&(run, step, call.call.clone()))
            .cloned()
            .or_else(|| call.refused.clone());
        if probe {
            return Ok(answer.map(|text| RecordedCallResult {
                text,
                picture: None,
                image: false,
            }));
        }
        let text = match answer {
            Some(text) => text,
            None => {
                let snapshot = snapshot.ok_or_else(|| {
                    format!("step {step} needs a history snapshot to replay a Subagent call")
                })?;
                replayed_subagent_answer(state, snapshot, run, step, call)?
            }
        };

        return Ok(Some(RecordedCallResult {
            text,
            picture: None,
            image: false,
        }));
    }
    if is_load_tools_call(call) {
        // A refused load kept the failed Action the loop ran for it.
        if let Some(text) = historical_refusal(run_approvals, call, actions, mcp) {
            return Ok(Some(text));
        }
        let answer = state
            .memory_answer(run, step, &call.call)
            .map(str::to_owned)
            .or_else(|| call.refused.clone());
        return Ok(answer.map(|text| RecordedCallResult {
            text,
            picture: None,
            image: false,
        }));
    }
    let Some(action) = actions.next() else {
        return Ok(None);
    };
    if !call_matches_action(run_approvals, action, call, mcp) {
        return Err(format!("step {step}'s calls do not match its results"));
    }
    if probe && !action.finished {
        return Ok(None);
    }
    // A picture the action made travels with its result, as it did when the
    // Model first read the live result. The map holds only pictures verified
    // against the digest the record names, and it is empty when the run's
    // Model cannot read images, so the text travels alone then.
    let picture = action
        .image
        .as_deref()
        .and_then(|digest| pictures.get(digest))
        .cloned();

    Ok(Some(RecordedCallResult {
        text: action_result_text(action),
        image: action.image.is_some(),
        picture,
    }))
}

/// Consumes the failed Action an old record kept for a record-operation call
/// it did not know, and returns the text the Model read.
fn historical_refusal(
    run_approvals: &[neha_record::state::ApprovalView],
    call: &neha::record::RecordedCall,
    actions: &mut std::slice::Iter<'_, &neha_record::state::ActionView>,
    mcp: &McpCatalog,
) -> Option<RecordedCallResult> {
    let historical = call.refused.is_some()
        && actions.as_slice().first().is_some_and(|action| {
            call_matches_action(run_approvals, action, call, mcp)
                && action.finished
                && action.status == RecordedActionStatus::Failed
        });
    if !historical {
        return None;
    }
    let action = actions.next().expect("the matching action is next");

    Some(RecordedCallResult {
        text: action_result_text(action),
        picture: None,
        image: false,
    })
}

/// The text the Model reads for one finished action.
///
/// The same rule the loop uses when it records a result: a successful action
/// yields its output, and a failed one yields its reason with any extra output
/// after it.
pub(crate) fn action_result_text(action: &neha_record::state::ActionView) -> String {
    neha_record::state::taint::action_result_text(action)
}

/// The name the Model used for one recorded call.
///
/// A server's tool is in the record by its server and its original name; the
/// Model used the name the Space formed when it offered it, which the record
/// keeps next to the identity. A tool the server no longer offers keeps that
/// name, so the conversation still reads the same; an older record that kept
/// no name gets a syntactic name no run offers, and the run refuses it.
pub fn recorded_model_name(mcp: &McpCatalog, call: &neha::record::RecordedCall) -> String {
    if let Some(server) = call.server {
        if let Some(name) = &call.model_name {
            return name.clone();
        }
        return recorded_mcp_model_name(mcp, server, &call.tool);
    }
    call.tool.clone()
}

/// The Model-facing name of one MCP server tool recorded by its server and
/// original tool name: the current catalog's name when it still offers the
/// tool, otherwise a syntactic unavailable placeholder.
pub fn recorded_mcp_model_name(mcp: &McpCatalog, server: Id, tool: &str) -> String {
    if let Some(name) = mcp.model_name(server, tool) {
        return name.to_owned();
    }
    let digest = neha::blob::digest(format!("{server}/{tool}").as_bytes());
    format!("mcp__unavailable__{}", &digest[..16])
}

/// Unwraps target MCP arguments when `call` was routed through `call_mcp_tool`
/// and is being matched against a server-bound `ActionView` or `ApprovalView`.
fn effective_call_arguments_for_mcp<'a>(
    call: &'a neha::record::RecordedCall,
    has_server: bool,
) -> std::borrow::Cow<'a, serde_json::Value> {
    if has_server
        && (call.model_name.as_deref() == Some(neha_loop::tools::CALL_MCP_TOOL)
            || (call.server.is_none() && neha_loop::tools::is_call_mcp_tool(&call.tool)))
        && let Ok(gateway) = neha_loop::tools::unwrap_call_mcp_tool(&call.arguments)
    {
        return std::borrow::Cow::Owned(gateway.arguments);
    }
    std::borrow::Cow::Borrowed(&call.arguments)
}

/// Whether one recorded action is the result of one recorded call.
///
/// A call that ran names the server and the tool's original name; a call that
/// never ran names the tool the Model used.
fn call_matches_action(
    run_approvals: &[neha_record::state::ApprovalView],
    action: &neha_record::state::ActionView,
    call: &neha::record::RecordedCall,
    mcp: &McpCatalog,
) -> bool {
    let effective_call_args = effective_call_arguments_for_mcp(call, action.server.is_some());
    let action_identity =
        neha::tool::identity_arguments_for_tool(&call.tool, action.server, &action.arguments);
    let call_identity =
        neha::tool::identity_arguments_for_tool(&call.tool, call.server, &effective_call_args);
    let matched = if action_identity == call_identity {
        true
    } else {
        // A User's edited outgoing draft replaces the recorded call's values
        // when the action starts. The same step can wait a second time or
        // crash and resume, so the edited arguments still pair with the
        // original recorded call when applying its final approval draft
        // reproduces the action's identity.
        run_approvals
            .iter()
            .find(|approval| approval.action == action.id)
            .and_then(|approval| {
                let draft = approval.outgoing_draft.as_ref()?;
                let values = approval
                    .decided_outgoing_draft
                    .as_ref()
                    .unwrap_or(&draft.values);
                let effective = neha::record::apply_outgoing_draft_override(
                    &effective_call_args,
                    draft,
                    values,
                )
                .ok()?;
                Some(
                    neha::tool::identity_arguments_for_tool(
                        &call.tool,
                        action.server,
                        &action.arguments,
                    ) == neha::tool::identity_arguments_for_tool(
                        &call.tool,
                        call.server,
                        &effective,
                    ),
                )
            })
            .unwrap_or(false)
    };
    if !matched {
        return false;
    }
    if action.server.is_some() {
        return action.server == call.server && action.tool == call.tool;
    }
    action.tool == call.tool || action.tool == recorded_model_name(mcp, call)
}

/// Rebuilds the Messages and the [`Resume`] one waiting run continues from.
///
/// Walks the record's replies in step order: every completed step becomes the
/// assistant Message with its calls and one tool result per recorded action,
/// and the waiting step becomes a `Resume` whose calls before `from` already
/// have their results. A step whose actions do not line up with its calls, or
/// an action that started and never finished, cannot be resumed.
pub fn prepare_resume(
    state: &neha_record::state::ReplayState,
    run: &neha_record::state::RunView,
    input: RecoveryInput<'_>,
    pictures: &HashMap<String, Picture>,
) -> Result<
    (
        Vec<neha_loop::Message>,
        Vec<crate::run::HistoryCursor>,
        Resume,
        neha::usage::Usage,
    ),
    BotError,
> {
    let vault_requests: Vec<neha_record::state::VaultRequestView> = state
        .cold()
        .vault_requests_iter()
        .filter(|request| request.run == run.id)
        .cloned()
        .collect();
    let run_approvals = replay_run_approvals(state, run.id);
    prepare_resume_with(
        state.hot(),
        run,
        &run_approvals,
        &vault_requests,
        input,
        pictures,
    )
}

/// Rebuilds the Messages and the [`Resume`] one waiting run continues from,
/// using SQL-loaded Approval and Vault request rows for `run` instead of Hot
/// `State::approvals` / `State::vault_requests`.
pub fn prepare_resume_with(
    state: &State,
    run: &neha_record::state::RunView,
    run_approvals: &[neha_record::state::ApprovalView],
    run_vault_requests: &[neha_record::state::VaultRequestView],
    input: RecoveryInput<'_>,
    pictures: &HashMap<String, Picture>,
) -> Result<
    (
        Vec<neha_loop::Message>,
        Vec<crate::run::HistoryCursor>,
        Resume,
        neha::usage::Usage,
    ),
    BotError,
> {
    let RecoveryInput {
        history: mut messages,
        history_cursors,
        snapshot,
        mcp,
    } = input;
    if run.actions.iter().any(|action| {
        action.status == RecordedActionStatus::Unknown
            && !(action.finished
                && run.steps.iter().any(|step| step.index == action.step)
                && is_restart_recovered_unknown(action))
    }) {
        return Err(BotError::internal(
            "an action started and never returned; it cannot run again",
        ));
    }
    let replies = state.run_replies(run.id);
    let mut base_usage = neha::usage::Usage::default();
    let mut current = None;
    for recorded in replies {
        let actions: Vec<&neha_record::state::ActionView> = run
            .actions
            .iter()
            .filter(|action| action.step == recorded.step)
            .collect();
        if let Some(completed) = run.steps.iter().find(|step| step.index == recorded.step) {
            if completed.tool_calls as usize != recorded.calls.len() {
                return Err(BotError::internal("a step's calls do not match its result"));
            }
            append_replay_with(
                state,
                run_approvals,
                &snapshot,
                run.id,
                &mut messages,
                recorded.step,
                recorded,
                &actions,
                &completed.skipped,
                mcp,
                pictures,
            )
            .map_err(BotError::internal)?;
            base_usage += recorded.usage.unwrap_or_default();
            continue;
        }
        if current.is_some() {
            return Err(BotError::internal(
                "a run has more than one unfinished step",
            ));
        }
        let skipped = state.wait_skips.get(&run.id).cloned().unwrap_or_default();
        let mut remaining_actions = actions.iter();
        let mut consumed_skips = vec![false; skipped.len()];
        let mut from = recorded.calls.len();
        let mut approved_action = None;
        let mut handoff = false;
        let mut after_wait = false;
        for (index, call) in recorded.calls.iter().enumerate() {
            let position = u32::try_from(index).unwrap_or(u32::MAX);
            let approval = run_approvals.iter().find(|approval| {
                approval.run == run.id
                    && approval.step == recorded.step
                    && approval.index == position
            });
            // A denied call resumes like an expired one: the step skips it and
            // keeps the handoff rule its card recorded.
            if approval.is_some_and(|approval| approval.expired || approval.decided == Some(false))
            {
                handoff |= approval.is_some_and(|approval| approval.handoff);
            }
            if state.questions.values().any(|question| {
                question.run == run.id
                    && question.step == recorded.step
                    && question.index == position
                    && (question.call != call.call
                        || call.tool != neha_loop::tools::ASK_USER
                        || call.server.is_some())
            }) {
                return Err(BotError::internal(
                    "the Question does not name its position's call",
                ));
            }
            if run_vault_requests.iter().any(|request| {
                request.run == run.id
                    && request.step == recorded.step
                    && request.index == position
                    && (request.call != call.call
                        || call.tool != neha_loop::tools::REQUEST_CREDENTIAL
                        || call.server.is_some())
            }) {
                return Err(BotError::internal(
                    "the credential request does not name its position's call",
                ));
            }
            if let Some(skip) = consumed_skips.iter().enumerate().find_map(|(index, used)| {
                (!used && skipped[index].answers(position, &call.call)).then_some(index)
            }) {
                consumed_skips[skip] = true;
                after_wait = true;
                continue;
            }
            if is_memory_call(call) {
                // A memory call from before the tool existed kept the failed
                // Action it ran as. Consume it so the step's calls still line
                // up with its results.
                let historical = call.refused.is_some()
                    && remaining_actions.as_slice().first().is_some_and(|action| {
                        call_matches_action(run_approvals, action, call, mcp)
                            && action.finished
                            && action.status == RecordedActionStatus::Failed
                    });
                if historical {
                    remaining_actions.next();
                    after_wait = true;
                    continue;
                }
                if state
                    .memory_answer(run.id, recorded.step, &call.call)
                    .is_some()
                    || call.refused.is_some()
                {
                    after_wait = true;
                    continue;
                }
                // Its Review card is the unfinished wait: an allowed answer
                // resumes this call, a denial lets the dispatch record the
                // skipped result.
                if let Some(approval) = approval {
                    handoff |= approval.handoff;
                    if approval.decided == Some(true) {
                        from = index;
                        approved_action = Some(approval.action);
                        break;
                    }
                    if approval.decided == Some(false) || approval.expired {
                        from = index;
                        break;
                    }
                    return Err(BotError::internal("a pending approval cannot resume a run"));
                }
                if after_wait {
                    from = index;
                    break;
                }
                // A record written before memory answers keeps a stand-in.
                continue;
            } else if is_plan_call(call) {
                if state
                    .plan_write(run.id, recorded.step, &call.call)
                    .is_some()
                    || state
                        .memory_answer(run.id, recorded.step, &call.call)
                        .is_some()
                    || call.refused.is_some()
                {
                    after_wait = true;
                    continue;
                }
                if after_wait {
                    from = index;
                    break;
                }
                return Err(BotError::internal("a plan call has no recorded result"));
            } else if is_vault_call(call) {
                if state
                    .vault_answer(run.id, recorded.step, &call.call)
                    .is_some()
                    || call.refused.is_some()
                {
                    after_wait = true;
                    continue;
                }
                if after_wait {
                    from = index;
                    break;
                }
                if call.tool != neha_loop::tools::REQUEST_CREDENTIAL {
                    // A record written before Vault answers keeps a stand-in.
                    continue;
                }
            } else if is_question_call(call) {
                if question_answer(state, Some(&snapshot), run.id, recorded.step, &call.call)
                    .is_some()
                    || call.refused.is_some()
                {
                    after_wait = true;
                    continue;
                }
            } else if is_subagent_call(call) {
                if subagent_call_finished(state, &snapshot, run.id, recorded.step, call) {
                    after_wait = true;
                    continue;
                }
                // A list has no effect to repeat: running it answers it and
                // records the answer. A spawn, send, or stop without its
                // effect still fails closed.
                if after_wait || is_subagent_list(call) {
                    from = index;
                    break;
                }
                return Err(BotError::internal("a Subagent call has no recorded result"));
            } else if is_load_tools_call(call) {
                // A refused load kept the failed Action the loop ran for it;
                // consume that action so the step's calls still line up.
                let historical = call.refused.is_some()
                    && remaining_actions.as_slice().first().is_some_and(|action| {
                        call_matches_action(run_approvals, action, call, mcp)
                            && action.finished
                            && action.status == RecordedActionStatus::Failed
                    });
                if historical {
                    remaining_actions.next();
                    after_wait = true;
                    continue;
                }
                if state
                    .memory_answer(run.id, recorded.step, &call.call)
                    .is_some()
                {
                    after_wait = true;
                    continue;
                }
                // The reply was recorded before the load answered: the
                // dispatch answers this call from the catalog.
                from = index;
                break;
            } else if let Some(action) = remaining_actions.next() {
                if !call_matches_action(run_approvals, action, call, mcp) {
                    return Err(BotError::internal(
                        "a step's calls do not match its results",
                    ));
                }
                continue;
            }

            if let Some(approval) = approval {
                if approval.decided == Some(true) {
                    let effective_call_args =
                        effective_call_arguments_for_mcp(call, approval.server.is_some());
                    if approval.tool != call.tool
                        || approval.server != call.server
                        || neha::tool::identity_arguments_for_tool(
                            &call.tool,
                            approval.server,
                            &approval.arguments,
                        ) != neha::tool::identity_arguments_for_tool(
                            &call.tool,
                            call.server,
                            &effective_call_args,
                        )
                    {
                        return Err(BotError::internal(
                            "the approval does not name its position's call",
                        ));
                    }
                    from = index;
                    approved_action = Some(approval.action);
                    handoff = approval.handoff;
                    break;
                }
                if approval.expired {
                    return Err(BotError::internal(
                        "an expired approval has no recorded skip",
                    ));
                }
                if approval.decided == Some(false) {
                    // A record that denied the call but wrote no skip (a build
                    // before denials resumed Runs) continues from the call, so
                    // the dispatch refuses the retry instead of asking again.
                    from = index;
                    break;
                }
                return Err(BotError::internal("a pending approval cannot resume a run"));
            }
            let question = state.questions.values().find(|question| {
                question.run == run.id
                    && question.step == recorded.step
                    && question.index == position
            });
            if let Some(question) = question {
                if question.call != call.call
                    || call.tool != neha_loop::tools::ASK_USER
                    || call.server.is_some()
                {
                    return Err(BotError::internal(
                        "the Question does not name its position's call",
                    ));
                }
                if !question.pending() {
                    from = index;
                    break;
                }
                return Err(BotError::internal("a pending Question cannot resume a run"));
            }
            let request = run_vault_requests.iter().find(|request| {
                request.run == run.id && request.step == recorded.step && request.index == position
            });
            if let Some(request) = request {
                if request.call != call.call
                    || call.tool != neha_loop::tools::REQUEST_CREDENTIAL
                    || call.server.is_some()
                {
                    return Err(BotError::internal(
                        "the credential request does not name its position's call",
                    ));
                }
                if !request.pending() && !request.answered {
                    from = index;
                    break;
                }
                if request.answered {
                    continue;
                }
                return Err(BotError::internal(
                    "a pending credential request cannot resume a run",
                ));
            }
            if after_wait {
                from = index;
                break;
            }
            return Err(BotError::internal(
                "a run step has a call with no recorded result",
            ));
        }
        current = Some((recorded, from, approved_action, handoff, skipped));
        break;
    }
    let (reply, from, approved_action, handoff, skipped) =
        current.ok_or_else(|| BotError::internal("the run has no unfinished step to resume"))?;
    let actions: Vec<&neha_record::state::ActionView> = run
        .actions
        .iter()
        .filter(|action| action.step == reply.step)
        .collect();
    // The steered Messages this reply read come before its assistant turn.
    append_steers(
        state,
        &snapshot,
        run.id,
        &mut messages,
        reply.step,
        &reply.consumed_steers,
    )
    .map_err(BotError::internal)?;
    append_deliveries(
        &snapshot,
        reply.step,
        &mut messages,
        &reply.consumed_deliveries,
    )
    .map_err(BotError::internal)?;
    append_results(
        state,
        run_approvals,
        &snapshot,
        run.id,
        &mut messages,
        reply.step,
        &reply.calls[..from],
        &actions,
        &skipped,
        mcp,
        pictures,
    )
    .map_err(BotError::internal)?;
    let resume = Resume {
        step: reply.step,
        content: reply.content.clone(),
        calls: reply
            .calls
            .iter()
            .map(|call| LoopCall {
                call: call.call.clone(),
                tool: recorded_model_name(mcp, call),
                server: call.server,
                tool_name: call.server.map(|_| call.tool.clone()),
                arguments: call.arguments.clone(),
                refused: call.refused.clone(),
            })
            .collect(),
        from,
        approved_action,
        usage: reply.usage.unwrap_or_default(),
        recovered: false,
        handoff,
        skipped,
        observation_recorded: state.observed_after_handoff(run.id),
        continuation: None,
        web_activities: reply.web_activities.clone(),
    };

    Ok((messages, history_cursors, resume, base_usage))
}

/// Plans how one run this Space start found interrupted continues.
///
/// The record is replayed rather than guessed: a completed step becomes the
/// assistant Message with its calls and one tool result per action; the step in
/// flight becomes a `Resume` whose finished calls already have their results.
/// An action that started and never returned is *not* run again: a write can
/// be verified from its file, and anything else is refused as unresumable.
#[cfg(any(test, feature = "test-support"))]
pub fn prepare_recovery(
    state: &neha_record::state::ReplayState,
    run: &neha_record::state::RunView,
    input: RecoveryInput<'_>,
    pictures: &HashMap<String, Picture>,
) -> Result<RecoveryPlan, String> {
    let run_approvals = replay_run_approvals(state, run.id);
    prepare_recovery_with(state.hot(), run, &run_approvals, input, pictures)
}

/// Returns the Approval cards the cold store holds for one Run.
fn replay_run_approvals(
    state: &neha_record::state::ReplayState,
    run: Id,
) -> Vec<neha_record::state::ApprovalView> {
    state
        .cold()
        .approvals_iter()
        .filter(|approval| approval.run == run)
        .cloned()
        .collect()
}

/// Plans how one run this Space start found interrupted continues, using
/// SQL-loaded Approval rows for `run` instead of Hot `State::approvals`.
pub fn prepare_recovery_with(
    state: &State,
    run: &neha_record::state::RunView,
    run_approvals: &[neha_record::state::ApprovalView],
    input: RecoveryInput<'_>,
    pictures: &HashMap<String, Picture>,
) -> Result<RecoveryPlan, String> {
    let RecoveryInput {
        mut history,
        history_cursors,
        snapshot,
        mcp,
    } = input;
    // A step is recorded only when it completed, one at a time from one.
    for (position, step) in run.steps.iter().enumerate() {
        if step.index != position as u32 + 1 {
            return Err("its step numbers are not in order".to_owned());
        }
    }
    let next_step = run.steps.last().map_or(1, |step| step.index + 1);
    if run
        .actions
        .iter()
        .any(|action| action.step == 0 || action.step > next_step)
    {
        return Err("its actions name a step the record does not hold".to_owned());
    }
    // The calls the step in flight skipped before its wait resume at their
    // positions, recorded with the wait.
    let skipped = state.wait_skips.get(&run.id).cloned().unwrap_or_default();

    let replies = state.run_replies(run.id);
    let mut base_usage = neha::usage::Usage::default();
    for step in run.steps.iter().filter(|step| step.index < next_step) {
        let reply = replies
            .iter()
            .find(|reply| reply.step == step.index)
            .ok_or_else(|| format!("step {} has no recorded reply", step.index))?;
        if reply.calls.len() as u32 != step.tool_calls {
            return Err(format!(
                "step {} does not hold every call it requested",
                step.index
            ));
        }
        let actions: Vec<&neha_record::state::ActionView> = run
            .actions
            .iter()
            .filter(|action| action.step == step.index)
            .collect();
        for action in &actions {
            if !action.finished
                || (action.status == RecordedActionStatus::Unknown
                    && !is_restart_recovered_unknown(action))
            {
                return Err(format!(
                    "step {} has an action that did not finish cleanly",
                    step.index
                ));
            }
        }
        append_replay_with(
            state,
            run_approvals,
            &snapshot,
            run.id,
            &mut history,
            step.index,
            reply,
            &actions,
            &step.skipped,
            mcp,
            pictures,
        )?;
        base_usage += reply.usage.unwrap_or_default();
    }

    // A recorded final step is the answer: the Space stopped before recording
    // the run's end, not before the Model called again. Once a steer or
    // delivery continuation already recorded a reply or action at `next_step`,
    // that newer step owns the recovery outcome instead of the completed step.
    let has_later_step = replies.iter().any(|reply| reply.step >= next_step)
        || run.actions.iter().any(|action| action.step >= next_step);
    if !has_later_step
        && let Some(last) = run.steps.last()
        && last.tool_calls == 0
        && state.unconsumed_steers(run.id).is_empty()
    {
        let reply = replies
            .iter()
            .find(|reply| reply.step == last.index)
            .ok_or_else(|| format!("step {} has no recorded reply", last.index))?;
        if reply.calls.is_empty() && !run.actions.iter().any(|action| action.step == last.index) {
            let content = reply.content.clone().unwrap_or_default();
            let may_end_silently = allows_silent(state, run);
            let empty_or_sentinel = content.trim().is_empty()
                || matches!(
                    neha_loop::silent::classify_final_reply(&content, may_end_silently),
                    neha_loop::silent::FinalReply::Sentinel(_)
                );
            return Ok(if empty_or_sentinel && !may_end_silently {
                RecoveryPlan::Final {
                    text: "The Model returned an empty reply.".to_owned(),
                    succeeded: false,
                    usage: base_usage,
                    record_step: None,
                    reply_usage: neha::usage::Usage::default(),
                }
            } else {
                RecoveryPlan::Final {
                    text: content,
                    succeeded: true,
                    usage: base_usage,
                    record_step: None,
                    reply_usage: neha::usage::Usage::default(),
                }
            });
        }
    }
    let Some(reply) = replies.iter().find(|reply| reply.step == next_step) else {
        if run.actions.iter().any(|action| action.step == next_step) {
            return Err(format!(
                "step {} has actions but no recorded reply",
                next_step
            ));
        }
        return Ok(RecoveryPlan::Continue(Box::new(ContinuePlan {
            next_step,
            history,
            history_cursors,
            resume: None,
            base_usage,
            unknown: None,
        })));
    };

    if reply.calls.is_empty() {
        // The Model's final answer was recorded; the Space stopped before the
        // run's own end.
        let actions: Vec<&neha_record::state::ActionView> = run
            .actions
            .iter()
            .filter(|action| action.step == next_step)
            .collect();
        if !actions.is_empty() {
            return Err(format!(
                "step {} has a final answer but also actions",
                next_step
            ));
        }
        // The answer raced a steer: recording the step and ending the Run
        // would lose the Message, so the continuation records the step and
        // reads the steer at the next one.
        if !state.unconsumed_steers(run.id).is_empty() {
            append_steers(
                state,
                &snapshot,
                run.id,
                &mut history,
                next_step,
                &reply.consumed_steers,
            )?;
            append_deliveries(
                &snapshot,
                next_step,
                &mut history,
                &reply.consumed_deliveries,
            )?;
            let resume = Resume {
                step: next_step,
                content: reply.content.clone(),
                calls: Vec::new(),
                from: 0,
                approved_action: None,
                usage: reply.usage.unwrap_or_default(),
                recovered: true,
                handoff: false,
                skipped: Vec::new(),
                observation_recorded: state.observed_after_handoff(run.id),
                continuation: None,
                web_activities: reply.web_activities.clone(),
            };
            return Ok(RecoveryPlan::Continue(Box::new(ContinuePlan {
                next_step,
                history,
                history_cursors,
                resume: Some(resume),
                base_usage,
                unknown: None,
            })));
        }
        let usage = base_usage + reply.usage.unwrap_or_default();
        let content = reply.content.clone().unwrap_or_default();
        let may_end_silently = allows_silent(state, run);
        let empty_or_sentinel = content.trim().is_empty()
            || matches!(
                neha_loop::silent::classify_final_reply(&content, may_end_silently),
                neha_loop::silent::FinalReply::Sentinel(_)
            );
        return Ok(if empty_or_sentinel && !may_end_silently {
            RecoveryPlan::Final {
                text: "The Model returned an empty reply.".to_owned(),
                succeeded: false,
                usage,
                record_step: Some(next_step),
                reply_usage: reply.usage.unwrap_or_default(),
            }
        } else {
            RecoveryPlan::Final {
                text: content,
                succeeded: true,
                usage,
                record_step: Some(next_step),
                reply_usage: reply.usage.unwrap_or_default(),
            }
        });
    }

    let actions: Vec<&neha_record::state::ActionView> = run
        .actions
        .iter()
        .filter(|action| action.step == next_step)
        .collect();
    // The step continues at the first call without evidence that it finished.
    // A Computer call has its action's result; a record call has its recorded
    // answer or plan. Calls before that point replay from the record, and the
    // call at it runs for real, so a write that never happened happens once
    // and a write that happened is not repeated.
    let mut action_iter = actions.iter();
    let mut from = 0;
    for (index, call) in reply.calls.iter().enumerate() {
        let position = u32::try_from(index).unwrap_or(u32::MAX);
        // A call the step recorded as skipped never ran and has no action: it
        // is a replayed result. The position is the reply's own ordinal, so
        // two Model-supplied calls that share an identifier stay
        // distinguishable.
        if skipped
            .iter()
            .any(|skip| skip.answers(position, &call.call))
        {
            from = index + 1;
            continue;
        }
        if is_memory_call(call) {
            // A memory call from before the tool existed kept the failed
            // Action it ran as; consume it so the step's results still line
            // up, and the refusal it kept answers the call.
            let historical = call.refused.is_some()
                && action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(run_approvals, action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
            if historical {
                action_iter.next();
                from = index + 1;
                continue;
            }
            if state.memory_answer(run.id, next_step, &call.call).is_none() {
                from = index;
                break;
            }
            from = index + 1;
            continue;
        }
        // A refused plan call never wrote a plan; its refusal is recorded as
        // a memory answer (or, in an older record, in the reply), while a
        // successful one has the list it wrote.
        if is_plan_call(call) {
            if call.refused.is_some() {
                // A refusal recorded before the tool existed kept the failed
                // Action it ran as. Consume that action when the record holds
                // it, so the step's calls still line up with its results.
                let historical = action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(run_approvals, action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
                if historical {
                    action_iter.next();
                }
                from = index + 1;
                continue;
            }
            if state.plan_write(run.id, next_step, &call.call).is_some()
                || state.memory_answer(run.id, next_step, &call.call).is_some()
            {
                from = index + 1;
                continue;
            }
            from = index;
            break;
        }
        // A Vault call has its recorded answer when it finished; a request the
        // User has not saved yet leaves the step at it. A save resumes the run
        // through the request's own path, so only an answered call is evidence
        // here.
        if is_vault_call(call) {
            if call.refused.is_some() {
                // A refusal recorded before the Vault tool existed kept the
                // failed Action it ran as. Consume that action when the record
                // holds it, so the step's calls still line up with its results.
                let historical = action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(run_approvals, action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
                if historical {
                    action_iter.next();
                }
                from = index + 1;
                continue;
            }
            if state.vault_answer(run.id, next_step, &call.call).is_some() {
                from = index + 1;
                continue;
            }
            from = index;
            break;
        }
        if is_question_call(call) {
            if call.refused.is_some() {
                let historical = action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(run_approvals, action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
                if historical {
                    action_iter.next();
                }
                from = index + 1;
                continue;
            }
            if question_answer(state, Some(&snapshot), run.id, next_step, &call.call).is_some() {
                from = index + 1;
                continue;
            }
            from = index;
            break;
        }
        if is_subagent_call(call) {
            if subagent_call_finished(state, &snapshot, run.id, next_step, call) {
                from = index + 1;
                continue;
            }
            from = index;
            break;
        }
        if is_load_tools_call(call) {
            // A refused load kept the failed Action the loop ran for it;
            // consume that action so the step's calls still line up.
            let historical = call.refused.is_some()
                && action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(run_approvals, action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
            if historical {
                action_iter.next();
                from = index + 1;
                continue;
            }
            if state.memory_answer(run.id, next_step, &call.call).is_some() {
                from = index + 1;
                continue;
            }
            from = index;
            break;
        }
        let Some(action) = action_iter.next() else {
            from = index;
            break;
        };
        if !call_matches_action(run_approvals, action, call, mcp) {
            return Err(format!(
                "step {next_step}'s actions do not line up with its calls"
            ));
        }
        if call.refused.is_some()
            && !(action.finished && action.status == RecordedActionStatus::Failed)
        {
            // A refused call never runs, but the loop records its refusal as a
            // failed result so the Model can read it; a replay keeps that
            // result. A bare started refused action is not a safe replay.
            return Err(format!(
                "step {next_step}'s refused call has no recorded failure"
            ));
        }
        from = index + 1;
    }
    if action_iter.next().is_some() {
        return Err(format!(
            "step {next_step} has actions after a call without a recorded result"
        ));
    }
    if let Some(position) = actions
        .iter()
        .position(|action| action.status == RecordedActionStatus::Unknown)
    {
        // Actions run in order, so nothing after an unfinished action may have
        // started. Only a write can be checked from its effect.
        if position + 1 != actions.len() {
            return Err(format!(
                "step {next_step} has actions after one that never returned"
            ));
        }
        if actions[position].finished {
            // The Computer answered and its result was unknown (for example a
            // lost channel). That is a terminal answer, not something to
            // verify from the machine now.
            return Err(format!(
                "step {next_step}'s {} action returned an unknown result",
                actions[position].tool
            ));
        }
        // Only a Computer write is checked from a file. A server's tool is
        // recorded under the name `write_file` too when the server gives such
        // a tool; it must never be verified against the Computer's disk.
        if !a_write_can_be_verified(actions[position]) {
            return Err(format!(
                "step {next_step}'s {} action never returned and cannot be verified",
                actions[position].tool
            ));
        }
        return Ok(RecoveryPlan::Continue(Box::new(ContinuePlan {
            next_step,
            history,
            history_cursors,
            resume: None,
            base_usage,
            unknown: Some(actions[position].clone()),
        })));
    }
    // The loop inserts the assistant Message itself when it rebuilds a
    // resumed step; the history ends with the results the calls before `from`
    // gave back: a Computer result or a recorded memory answer.
    append_steers(
        state,
        &snapshot,
        run.id,
        &mut history,
        next_step,
        &reply.consumed_steers,
    )?;
    append_deliveries(
        &snapshot,
        next_step,
        &mut history,
        &reply.consumed_deliveries,
    )?;
    append_results(
        state,
        run_approvals,
        &snapshot,
        run.id,
        &mut history,
        next_step,
        &reply.calls[..from],
        &actions,
        &skipped,
        mcp,
        pictures,
    )?;
    let calls: Vec<LoopCall> = reply
        .calls
        .iter()
        .map(|call| LoopCall {
            call: call.call.clone(),
            tool: recorded_model_name(mcp, call),
            server: call.server,
            tool_name: call.server.map(|_| call.tool.clone()),
            arguments: call.arguments.clone(),
            refused: call.refused.clone(),
        })
        .collect();
    // A run that resumes after a User held its screen does not run the calls
    // the reply made before the handoff: the screen changed under them. A
    // reply recorded after the handoff is the Model's post-handoff decision,
    // and the observation guard decides what it may run.
    let handoff = state.is_pre_handoff_reply(run.id, next_step);
    let resume = Resume {
        step: next_step,
        content: reply.content.clone(),
        calls,
        from,
        approved_action: None,
        usage: reply.usage.unwrap_or_default(),
        recovered: from == reply.calls.len(),
        handoff,
        skipped,
        observation_recorded: state.observed_after_handoff(run.id),
        continuation: None,
        web_activities: reply.web_activities.clone(),
    };
    Ok(RecoveryPlan::Continue(Box::new(ContinuePlan {
        next_step,
        history,
        history_cursors,
        resume: Some(resume),
        base_usage,
        unknown: None,
    })))
}

/// Loads one history snapshot and plans an interrupted Run from it.
pub async fn prepare_recovery_snapshot(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &neha_record::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
    allowed_origins: &[String],
    hosted_computer_availability: HostedComputerAvailability,
) -> Result<RecoveryPlan, String> {
    prepare_recovery_snapshot_with_memory_cutoff(
        store,
        state,
        run,
        mcp,
        pictures,
        None,
        None,
        allowed_origins,
        hosted_computer_availability,
    )
    .await
}

/// Builds a recovery plan, re-attaching window-delta memories
/// (`entry.seq > memory_cutoff_seq`) onto the Chat-history prefix and the prior
/// Bot Conversation tool trace so a recovery or steered continuation keeps
/// parity with its already-frozen system prompt.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_recovery_snapshot_with_memory_cutoff(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &neha_record::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
    memory_cutoff_seq: Option<neha::seq::Seq>,
    yielded_run: Option<Id>,
    allowed_origins: &[String],
    hosted_computer_availability: HostedComputerAvailability,
) -> Result<RecoveryPlan, String> {
    let prerequisite_evidence =
        super::prompt::load_prerequisite_evidence(store.backend(), state, run.id).await;
    let run_approvals = store
        .reader()
        .approvals_for_run(run.id)
        .await
        .map_err(|error| error.to_string())?;
    let bot_memories = if run.subagent.is_none() && memory_cutoff_seq.is_some() {
        store
            .reader()
            .bot_memories(run.bot, true)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let (snapshot, run, mut history, history_cursors, memory_window, has_recorded_steps) = {
        let (snapshot, state_guard) = super::prompt::load_history_snapshot(store, state, run.id)
            .await
            .map_err(|error| error.to_string())?;
        let run = state_guard
            .runs
            .get(&run.id)
            .cloned()
            .ok_or_else(|| "the Run is gone".to_owned())?;
        let has_recorded_steps =
            !run.steps.is_empty() || !state_guard.run_replies(run.id).is_empty();
        let (history, history_cursors, memory_window) = if run.subagent.is_some() {
            (
                super::prompt::subagent_history_from_snapshot(&snapshot, &run),
                Vec::new(),
                None,
            )
        } else {
            let memory_window = super::prompt::history_memory_window(&snapshot, Some(run.message));
            (
                super::prompt::history_messages_from_snapshot(
                    &snapshot,
                    &state_guard,
                    Some(run.message),
                    &prerequisite_evidence,
                ),
                super::prompt::history_cursors_from_snapshot(&snapshot, Some(run.message)),
                memory_window,
            )
        };
        (
            snapshot,
            run,
            history,
            history_cursors,
            memory_window,
            has_recorded_steps,
        )
    };
    if run.subagent.is_none()
        && let Some(cutoff) = memory_cutoff_seq
    {
        super::prompt::attach_window_memories(
            state,
            run.bot,
            run.chat,
            run.acting,
            &bot_memories,
            &history_cursors,
            &mut history,
            memory_window.is_some_and(|window| window.has_summary),
            cutoff,
        );
    }
    if run.subagent.is_none() {
        // Only attach live background sessions to the pre-Step-1 turn when no
        // step has been recorded yet; mutating the pre-Step-1 turn after
        // completed Steps 1..N would bust their KV-cache prefix and inject
        // processes started/exited during Steps 1..N anachronistically.
        if !has_recorded_steps {
            let background_processes = Box::pin(super::prompt::load_background_processes(
                store.backend(),
                state,
                &snapshot,
            ))
            .await;
            super::prompt::append_background_processes(
                &mut history,
                background_processes.as_deref(),
            );
        }
        // The Run's first request already carried these traces, so a recovery
        // or steered continuation rebuilds the same base history before
        // replaying the completed steps.
        let prior_tool_traces = Box::pin(super::prompt::load_prior_tool_traces(
            store.backend(),
            &snapshot,
        ))
        .await;
        let interrupted_context = Box::pin(super::prompt::load_interrupted_context(
            store.backend(),
            &snapshot,
            yielded_run,
        ))
        .await;
        super::prompt::apply_interrupted_context(
            &mut history,
            &history_cursors,
            memory_window,
            &interrupted_context,
        );
        let task_context =
            Box::pin(super::prompt::load_task_context(store.backend(), &snapshot)).await;
        let current_progress = Box::pin(super::prompt::load_current_progress(
            store.backend(),
            state,
            &snapshot,
        ))
        .await;
        super::prompt::append_task_context(&mut history, task_context.as_deref());
        super::prompt::append_current_progress(&mut history, current_progress.as_deref());
        super::prompt::append_hosted_computer_availability(
            &mut history,
            hosted_computer_availability,
        );
        let referenced_threads = Box::pin(super::prompt::load_referenced_threads_note(
            store.backend(),
            state,
            &snapshot,
            allowed_origins,
        ))
        .await
        .map_err(|error| error.to_string())?;
        super::prompt::append_referenced_threads_note(&mut history, referenced_threads.as_deref());
        let inserted_taint = if !prior_tool_traces.is_empty() {
            let state_guard = state.read().map_err(|_| "state lock poisoned".to_owned())?;
            let taint = super::prompt::insert_prior_tool_traces(
                &mut history,
                &history_cursors,
                memory_window.is_some_and(|window| window.has_summary),
                &snapshot,
                &prior_tool_traces,
                &state_guard,
                mcp,
            );
            drop(state_guard);
            taint
        } else {
            neha_record::state::taint::RunTaint::default()
        };
        super::prompt::inherit_run_taint(state, run.id, inserted_taint);
    }
    let state_guard = state.read().map_err(|_| "state lock poisoned".to_owned())?;
    let input = RecoveryInput {
        history,
        history_cursors,
        snapshot,
        mcp,
    };
    prepare_recovery_with(&state_guard, &run, &run_approvals, input, pictures)
}

#[cfg(test)]
mod tests {
    use neha::record::{ActionStatus as ActionStatusRecorded, RecordedCall, RunReply};
    use neha::seq::Seq;
    use neha::time::Timestamp;

    use super::*;
    use crate::run::journal::McpCatalog;
    use neha_record::state::{ActionView, ColdAccess as _, RunStatus, RunView, StepView};

    fn seq(value: i64) -> Seq {
        Seq::from_i64(value).expect("a non-negative cursor")
    }

    fn run() -> RunView {
        RunView {
            queued_at: None,
            cwd_configured: false,
            id: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            settles_command: true,
            allow_silent: true,
            origin: neha::record::RunOrigin::User,
            origin_attended: false,
            origin_automation: None,
            automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            budget_deadline: None,
            message: Id::new(),
            thread_id: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            result: None,
            delivered: false,
            tainted: None,
            external_taint: None,
            seq: seq(1),
            started: Some(seq(2)),
            started_at: Some(Timestamp::UNIX_EPOCH),
            finished_at: None,
            status: RunStatus::Running,
            reply: None,
            usage: None,
            usage_seq: seq(3),
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
            locale: None,
        }
    }

    fn recorded_call(call: &str, tool: &str, refused: Option<&str>) -> RecordedCall {
        RecordedCall {
            call: call.to_owned(),
            tool: tool.to_owned(),
            server: None,
            model_name: None,
            arguments: serde_json::json!({"command": "pwd"}),
            refused: refused.map(str::to_owned),
        }
    }

    fn action(
        tool: &str,
        finished: bool,
        status: ActionStatusRecorded,
        output: &str,
    ) -> ActionView {
        ActionView {
            id: Id::new(),
            step: 1,
            tool: tool.to_owned(),
            arguments: serde_json::json!({"command": "pwd"}),
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished,
            status,
            output: output.to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            computer: None,
            refused_reason: None,
            refused_computer: None,
        }
    }

    fn reply(run: Id, step: u32, calls: Vec<RecordedCall>) -> RunReply {
        RunReply {
            run,
            step,
            consumed_steers: Vec::new(),
            content: None,
            calls,
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),

            web_activities: Vec::new(),
        }
    }

    fn state_with(run: RunView, replies: Vec<RunReply>) -> neha_record::state::ReplayState {
        let id = run.id;
        let mut state = neha_record::state::ReplayState::default();
        state.runs.insert(id, run);
        state.replies.insert(id, replies);

        state
    }

    fn recovery_input<'a>(
        state: &neha_record::state::ReplayState,
        run: &RunView,
        mcp: &'a McpCatalog,
    ) -> RecoveryInput<'a> {
        let snapshot = HistorySnapshot::from_state(
            neha_record::store::read::HistoryRequest {
                run: run.id,
                chat: run.chat,
                thread: None,
                group: false,
                bot: run.bot,
                acting: run.acting,
                after: Seq::ZERO,
                cutoff: run.seq,
                run_seq: run.seq,
                subagent: None,
                message_ids: Vec::new(),
                run_ids: Vec::new(),
                include_subagent_catalog: false,
            },
            state,
        );
        RecoveryInput {
            history: Vec::new(),
            history_cursors: Vec::new(),
            snapshot,
            mcp,
        }
    }

    fn restart_closed_action(tool: &str, error: &str, finished: bool) -> ActionView {
        let mut closed = action(tool, finished, ActionStatusRecorded::Unknown, "closed body");
        closed.error = Some(error.to_owned());
        closed
    }

    #[test]
    fn restart_markers_identify_only_space_closed_unknowns() {
        let tier1 = restart_closed_action(
            neha_loop::tools::READ_FILE,
            RESTART_UNKNOWN_TIER1_MARKER,
            true,
        );
        let tier2 =
            restart_closed_action(neha_loop::tools::SHELL, RESTART_UNKNOWN_TIER2_MARKER, true);
        assert!(is_restart_recovered_unknown(&tier1));
        assert!(is_restart_recovered_unknown(&tier2));
        assert_eq!(
            restart_recovered_counts(&[tier1.clone(), tier2.clone()]),
            (1, 1)
        );
        let lost =
            restart_closed_action(neha_loop::tools::SHELL, "the Computer went offline", true);
        assert!(!is_restart_recovered_unknown(&lost));
        let unfinished =
            restart_closed_action(neha_loop::tools::SHELL, RESTART_UNKNOWN_TIER2_MARKER, false);
        assert!(
            !is_restart_recovered_unknown(&unfinished),
            "an unfinished action is never a restart closure"
        );
        let mut failed =
            restart_closed_action(neha_loop::tools::SHELL, RESTART_UNKNOWN_TIER2_MARKER, true);
        failed.status = ActionStatusRecorded::Failed;
        assert!(!is_restart_recovered_unknown(&failed));
    }

    #[test]
    fn restart_unknown_outputs_are_deterministic_and_carry_the_process_and_downtime_hints() {
        let tier1 = restart_unknown_tier1_output(None);
        assert!(tier1.starts_with("The Space restarted while this read-only action was running."));
        assert!(!tier1.contains("Downtime"));
        assert!(restart_unknown_tier1_output(Some(3)).ends_with("\nDowntime: ~3 min."));

        let shell = restart_unknown_tier2_output(neha_loop::tools::SHELL, None);
        assert!(shell.contains("Required recovery protocol:"));
        assert!(shell.contains("It was NOT run again"));
        assert!(!shell.contains("call `process_list` first to check whether"));
        assert!(!shell.contains("Downtime"));

        let process = restart_unknown_tier2_output(neha_loop::tools::PROCESS_START, Some(2));
        assert!(
            process.contains(
                "This was a `process_start` call: call `process_list` first to check whether the process is already running before starting a duplicate."
            ),
            "{process}"
        );
        assert!(process.ends_with("\nDowntime: ~2 min."));
    }

    #[test]
    fn a_restart_closed_step_replays_and_a_later_approval_resumes() {
        let mut run = run();
        let id = run.id;
        let mut closed =
            restart_closed_action(neha_loop::tools::SHELL, RESTART_UNKNOWN_TIER2_MARKER, true);
        closed.output = restart_unknown_tier2_output(neha_loop::tools::SHELL, Some(2));
        run.actions = vec![closed];
        run.steps = vec![StepView {
            index: 1,
            usage: None,
            tool_calls: 2,
            skipped: vec![neha::record::SkippedCall {
                call: "call-1".to_owned(),
                text: RESTART_SKIPPED_CALL_TEXT.to_owned(),
                index: Some(1),
            }],
            web_activities: Vec::new(),
        }];
        let step_one = reply(
            id,
            1,
            vec![
                recorded_call("call-0", neha_loop::tools::SHELL, None),
                recorded_call("call-1", neha_loop::tools::SHELL, None),
            ],
        );
        let mcp = McpCatalog::build(Vec::new());
        let state = state_with(run.clone(), vec![step_one]);
        let plan = prepare_recovery(
            &state,
            &run,
            recovery_input(&state, &run, &mcp),
            &HashMap::new(),
        )
        .expect("the restart-closed step replays");
        let RecoveryPlan::Continue(plan) = plan else {
            panic!("the same Run continues at the next step");
        };
        assert_eq!(plan.next_step, 2);
        assert!(plan.resume.is_none());
        assert_eq!(plan.history.len(), 3);
        let assistant = &plan.history[0];
        assert_eq!(assistant.tool_calls.len(), 2);
        assert!(plan.history[1].content.as_deref().is_some_and(|text| {
            text.contains(RESTART_UNKNOWN_TIER2_MARKER) && text.contains("Downtime: ~2 min.")
        }));
        assert_eq!(
            plan.history[2].content.as_deref(),
            Some(RESTART_SKIPPED_CALL_TEXT)
        );

        // The next step waits for an Approval that was later allowed. Resuming
        // must not trip on the earlier restart-closed Unknown action.
        let approval_id = Id::new();
        let action_id = Id::new();
        run.status = RunStatus::Waiting;
        run.approval = Some(approval_id);
        let mut state = state_with(
            run.clone(),
            vec![
                reply(
                    id,
                    1,
                    vec![
                        recorded_call("call-0", neha_loop::tools::SHELL, None),
                        recorded_call("call-1", neha_loop::tools::SHELL, None),
                    ],
                ),
                reply(
                    id,
                    2,
                    vec![recorded_call("call-2", neha_loop::tools::SHELL, None)],
                ),
            ],
        );
        let approval: neha_record::state::ApprovalView =
            serde_json::from_value(serde_json::json!({
                "approval": approval_id,
                "run": id,
                "bot": run.bot,
                "computer": Id::new(),
                "chat": run.chat,
                "acting": run.acting,
                "action": action_id,
                "index": 0,
                "step": 2,
                "call": "call-2",
                "tool": "shell",
                "arguments": {"command": "pwd"},
                "summary": "shell: pwd",
                "reason": "rule",
                "ambiguous": false,
                "rule": null,
                "lasting_scope": null,
                "server": null,
                "skill": null,
                "script": null,
                "script_sha256": null,
                "grant_folder": null,
                "cwd": null,
                "cautions": [],
                "decided": true,
                "seq": "0",
            }))
            .expect("a valid approval view");
        state.cold_mut().push_approval(approval);
        let (messages, _, resume, _) = prepare_resume(
            &state,
            &run,
            recovery_input(&state, &run, &mcp),
            &HashMap::new(),
        )
        .expect("a later approval resumes over a restart-closed step");
        assert_eq!(resume.step, 2);
        assert_eq!(resume.from, 0);
        assert_eq!(resume.approved_action, Some(action_id));
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].tool_calls.len(), 2);
    }

    #[test]
    fn lost_computer_unknown_and_unfinished_unknown_stay_rejected() {
        let mcp = McpCatalog::build(Vec::new());
        for (finished, error, expected) in [
            (
                true,
                "the Computer went offline",
                "returned an unknown result",
            ),
            (
                false,
                RESTART_UNKNOWN_TIER2_MARKER,
                "never returned and cannot be verified",
            ),
        ] {
            let mut run = run();
            let mut unknown = restart_closed_action(neha_loop::tools::SHELL, error, finished);
            unknown.output.clear();
            run.actions = vec![unknown];
            let id = run.id;
            let state = state_with(
                run.clone(),
                vec![reply(
                    id,
                    1,
                    vec![recorded_call("call-0", neha_loop::tools::SHELL, None)],
                )],
            );
            let Err(error) = prepare_recovery(
                &state,
                &run,
                recovery_input(&state, &run, &mcp),
                &HashMap::new(),
            ) else {
                panic!("a non-restart unknown action stays unresumable");
            };
            assert!(error.contains(expected), "{error}");
        }
        // A restart marker in the still-unfinished step is not history: the
        // resume path allows only closed actions in completed steps.
        let mut run = run();
        run.actions = vec![restart_closed_action(
            neha_loop::tools::SHELL,
            RESTART_UNKNOWN_TIER2_MARKER,
            true,
        )];
        let id = run.id;
        let state = state_with(
            run.clone(),
            vec![reply(
                id,
                1,
                vec![recorded_call("call-0", neha_loop::tools::SHELL, None)],
            )],
        );
        let error = prepare_resume(
            &state,
            &run,
            recovery_input(&state, &run, &mcp),
            &HashMap::new(),
        )
        .expect_err("an unclosed step cannot resume over its own action");
        assert!(
            matches!(error, BotError::Internal),
            "an unclosed step cannot resume over its own action: {error:?}"
        );
    }

    #[test]
    fn restart_step_closure_requires_the_unfinished_action_to_be_last() {
        let mut run = run();
        let id = run.id;
        let first = action(
            neha_loop::tools::SHELL,
            true,
            ActionStatusRecorded::Succeeded,
            "ok",
        );
        let mut middle =
            restart_closed_action(neha_loop::tools::SHELL, RESTART_UNKNOWN_TIER2_MARKER, false);
        middle.error = None;
        let last = action(
            neha_loop::tools::SHELL,
            true,
            ActionStatusRecorded::Succeeded,
            "later",
        );
        run.actions = vec![first.clone(), middle, last];
        let state = state_with(
            run.clone(),
            vec![reply(
                id,
                1,
                vec![
                    recorded_call("call-0", neha_loop::tools::SHELL, None),
                    recorded_call("call-1", neha_loop::tools::SHELL, None),
                    recorded_call("call-2", neha_loop::tools::SHELL, None),
                ],
            )],
        );
        let mcp = McpCatalog::build(Vec::new());
        assert!(
            plan_restart_step_closure(&state, &run, &[], &mcp).is_none(),
            "an action after the unfinished one is not closed"
        );

        let mut unfinished =
            restart_closed_action(neha_loop::tools::SHELL, RESTART_UNKNOWN_TIER2_MARKER, false);
        unfinished.error = None;
        run.actions = vec![first, unfinished];
        let mut state = state_with(
            run.clone(),
            vec![reply(
                id,
                1,
                vec![
                    recorded_call("call-0", neha_loop::tools::SHELL, None),
                    recorded_call("call-1", neha_loop::tools::SHELL, None),
                    recorded_call("call-2", neha_loop::tools::SHELL, None),
                ],
            )],
        );
        state.wait_skips.insert(
            id,
            vec![neha::record::SkippedCall {
                call: "call-0".to_owned(),
                text: "denied by user".to_owned(),
                index: Some(0),
            }],
        );
        // call-0 is skipped by the wait, so the first action belongs to
        // call-1 and the unfinished action is call-2, which is the last call.
        let plan = plan_restart_step_closure(&state, &run, &[], &mcp)
            .expect("the last started action closes the step");
        assert_eq!(plan.step, 1);
        assert_eq!(plan.tool_calls, 3);
        assert_eq!(plan.action_position, 2);
        assert_eq!(plan.skipped.len(), 1);
        assert_eq!(plan.skipped[0].call, "call-0");
        assert_eq!(plan.skipped[0].index, Some(0));
    }

    #[test]
    fn an_earlier_call_reads_while_a_later_call_is_still_running() {
        let mut run = run();
        run.actions = vec![action(
            "shell",
            true,
            ActionStatusRecorded::Succeeded,
            "the earlier output",
        )];
        run.steps = vec![StepView {
            index: 1,
            usage: None,
            tool_calls: 2,
            skipped: Vec::new(),

            web_activities: Vec::new(),
        }];
        let id = run.id;
        let state = state_with(
            run,
            vec![reply(
                id,
                1,
                vec![
                    recorded_call("call-0", "shell", None),
                    recorded_call("call-1", "shell", None),
                ],
            )],
        );
        let mcp = McpCatalog::build(Vec::new());

        let result = recorded_call_result(&state, id, &mcp, "call-0")
            .unwrap()
            .expect("the finished call reads back");
        assert_eq!(result.text, "the earlier output");
        assert!(
            recorded_call_result(&state, id, &mcp, "call-1")
                .unwrap()
                .is_none(),
            "a call the step has not reached answers no result"
        );
        assert!(
            recorded_call_result(&state, id, &mcp, "call-9")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn an_old_refused_history_call_reads_its_consumed_action() {
        let mut run = run();
        run.actions = vec![action(
            "search_history",
            true,
            ActionStatusRecorded::Failed,
            "there is no tool named search_history",
        )];
        run.steps = vec![StepView {
            index: 1,
            usage: None,
            tool_calls: 1,
            skipped: Vec::new(),

            web_activities: Vec::new(),
        }];
        let id = run.id;
        let state = state_with(
            run,
            vec![reply(
                id,
                1,
                vec![recorded_call(
                    "call-0",
                    "search_history",
                    Some("there is no tool named search_history"),
                )],
            )],
        );
        let mcp = McpCatalog::build(Vec::new());

        let result = recorded_call_result(&state, id, &mcp, "call-0")
            .unwrap()
            .expect("the failed Action answers the old call");
        assert!(
            result.text.contains("no tool named search_history"),
            "{result:?}"
        );
    }

    #[test]
    fn the_latest_step_that_names_a_call_answers_it() {
        let mut run = run();
        let mut finished = action(
            "shell",
            true,
            ActionStatusRecorded::Succeeded,
            "the second answer",
        );
        finished.step = 2;
        run.actions = vec![finished];
        let id = run.id;
        let state = state_with(
            run,
            vec![
                reply(
                    id,
                    1,
                    vec![recorded_call("same-id", "shell", Some("the first refusal"))],
                ),
                reply(id, 2, vec![recorded_call("same-id", "shell", None)]),
            ],
        );
        let mcp = McpCatalog::build(Vec::new());

        let result = recorded_call_result(&state, id, &mcp, "same-id")
            .unwrap()
            .expect("the later step's result wins");
        assert_eq!(result.text, "the second answer");
    }

    #[test]
    fn an_in_progress_step_honors_wait_skips_and_unfinished_actions() {
        let mut run = run();
        let finished = action(
            "shell",
            true,
            ActionStatusRecorded::Succeeded,
            "second call output",
        );
        let in_flight = action("shell", false, ActionStatusRecorded::Unknown, "");
        run.actions = vec![finished, in_flight];
        let id = run.id;
        let mut state = state_with(
            run,
            vec![reply(
                id,
                1,
                vec![
                    recorded_call("call-0", "shell", None),
                    recorded_call("call-1", "shell", None),
                    recorded_call("call-2", "shell", None),
                ],
            )],
        );
        state.wait_skips.insert(
            id,
            vec![neha::record::SkippedCall {
                index: Some(0),
                call: "call-0".to_owned(),
                text: "denied by user".to_owned(),
            }],
        );
        let mcp = McpCatalog::build(Vec::new());

        let skipped = recorded_call_result(&state, id, &mcp, "call-0")
            .unwrap()
            .expect("a denied call answers its skip text");
        assert_eq!(skipped.text, "denied by user");
        let second = recorded_call_result(&state, id, &mcp, "call-1")
            .unwrap()
            .expect("the call after a denied approval still aligns with its Action");
        assert_eq!(second.text, "second call output");
        assert!(
            recorded_call_result(&state, id, &mcp, "call-2")
                .unwrap()
                .is_none(),
            "an unfinished Action does not answer as a failed result"
        );
    }

    #[test]
    fn prepare_recovery_replays_a_refused_question_before_a_finished_action() {
        let mut run = run();
        let finished = action(
            "shell",
            true,
            ActionStatusRecorded::Succeeded,
            "finished output",
        );
        run.actions = vec![finished];
        let id = run.id;
        let state = state_with(
            run.clone(),
            vec![reply(
                id,
                1,
                vec![
                    recorded_call(
                        "call-q",
                        neha_loop::tools::ASK_USER,
                        Some("invalid ask_user arguments"),
                    ),
                    recorded_call("call-shell", "shell", None),
                    recorded_call("call-next", "shell", None),
                ],
            )],
        );
        let mcp = McpCatalog::build(Vec::new());
        let snapshot = HistorySnapshot::from_state(
            neha_record::store::read::HistoryRequest {
                run: id,
                chat: run.chat,
                thread: None,
                group: false,
                bot: run.bot,
                acting: run.acting,
                after: Seq::ZERO,
                cutoff: run.seq,
                run_seq: run.seq,
                subagent: None,
                message_ids: Vec::new(),
                run_ids: Vec::new(),
                include_subagent_catalog: false,
            },
            &state,
        );
        let input = RecoveryInput {
            history: Vec::new(),
            history_cursors: Vec::new(),
            snapshot,
            mcp: &mcp,
        };

        let plan = prepare_recovery(&state, &run, input, &HashMap::new())
            .expect("a refused ask_user before a finished Action must recover cleanly");
        let RecoveryPlan::Continue(plan) = plan else {
            panic!("the unfinished step continues from the remaining call");
        };
        let resume = plan.resume.expect("the step builds a Resume");
        assert_eq!(
            resume.from, 2,
            "both the refused ask_user and finished Action replay"
        );
        assert_eq!(plan.history.len(), 2);
        assert_eq!(
            plan.history[0].content.as_deref(),
            Some("invalid ask_user arguments")
        );
        assert_eq!(plan.history[1].content.as_deref(), Some("finished output"));
    }

    #[test]
    fn a_refused_plan_call_reads_its_recorded_answer() {
        let run = run();
        let id = run.id;
        let refusal = "The plan was not changed: this Task is assigned to another Bot.";
        let mut state = state_with(
            run,
            vec![reply(
                id,
                1,
                vec![recorded_call("call-plan", neha_loop::tools::PLAN, None)],
            )],
        );
        state
            .memory_answers
            .insert((id, 1, "call-plan".to_owned()), refusal.to_owned());
        let mcp = McpCatalog::build(Vec::new());

        let result = recorded_call_result(&state, id, &mcp, "call-plan")
            .unwrap()
            .expect("a refused plan call keeps its recorded answer");
        assert_eq!(result.text, refusal);
    }

    #[test]
    fn prepare_recovery_replays_a_refused_plan_before_a_finished_action() {
        let mut run = run();
        let finished = action(
            "shell",
            true,
            ActionStatusRecorded::Succeeded,
            "finished output",
        );
        run.actions = vec![finished];
        let id = run.id;
        let refusal = "The plan was not changed: this Task is assigned to another Bot.";
        let mut state = state_with(
            run.clone(),
            vec![reply(
                id,
                1,
                vec![
                    recorded_call("call-plan", neha_loop::tools::PLAN, None),
                    recorded_call("call-shell", "shell", None),
                    recorded_call("call-next", "shell", None),
                ],
            )],
        );
        state
            .memory_answers
            .insert((id, 1, "call-plan".to_owned()), refusal.to_owned());
        let mcp = McpCatalog::build(Vec::new());
        let input = recovery_input(&state, &run, &mcp);

        let plan = prepare_recovery(&state, &run, input, &HashMap::new())
            .expect("a refused plan call before a finished Action must recover cleanly");
        let RecoveryPlan::Continue(plan) = plan else {
            panic!("the unfinished step continues from the remaining call");
        };
        let resume = plan.resume.expect("the step builds a Resume");
        assert_eq!(
            resume.from, 2,
            "both the refused plan and finished Action replay"
        );
        assert_eq!(plan.history.len(), 2);
        assert_eq!(plan.history[0].content.as_deref(), Some(refusal));
        assert_eq!(plan.history[1].content.as_deref(), Some("finished output"));
    }

    #[test]
    fn restart_step_closure_accepts_a_refused_plan_before_the_unfinished_action() {
        let mut run = run();
        let id = run.id;
        let unfinished =
            restart_closed_action(neha_loop::tools::SHELL, RESTART_UNKNOWN_TIER2_MARKER, false);
        run.actions = vec![unfinished];
        let mut state = state_with(
            run.clone(),
            vec![reply(
                id,
                1,
                vec![
                    recorded_call("call-plan", neha_loop::tools::PLAN, None),
                    recorded_call("call-shell", neha_loop::tools::SHELL, None),
                ],
            )],
        );
        state
            .memory_answers
            .insert((id, 1, "call-plan".to_owned()), "refused".to_owned());
        let mcp = McpCatalog::build(Vec::new());

        let plan = plan_restart_step_closure(&state, &run, &[], &mcp)
            .expect("the recorded plan answer closes the step before the unfinished action");
        assert_eq!(plan.action_position, 1);
        assert_eq!(plan.tool_calls, 2);
    }

    #[test]
    fn a_builtin_call_matches_its_action_when_only_the_display_summary_differs() {
        let mcp = McpCatalog::build(Vec::new());
        let mut shell_action = action("shell", true, ActionStatusRecorded::Succeeded, "ok");
        shell_action.arguments = serde_json::json!({"command": "pwd", "summary": "checking"});
        let mut call = recorded_call("call-0", "shell", None);
        call.arguments = serde_json::json!({"command": "pwd"});
        assert!(
            call_matches_action(&[], &shell_action, &call, &mcp),
            "a summary dropped from one event copy still names the same call"
        );
        call.arguments = serde_json::json!({"command": "pwd", "summary": "another"});
        assert!(call_matches_action(&[], &shell_action, &call, &mcp));
        call.arguments = serde_json::json!({"command": "ls", "summary": "checking"});
        assert!(!call_matches_action(&[], &shell_action, &call, &mcp));

        // process_start's label is display-only like a summary.
        let mut start_action = action("process_start", true, ActionStatusRecorded::Succeeded, "ok");
        start_action.arguments = serde_json::json!({"command": "sleep 1", "label": "waiting"});
        let mut call = recorded_call("call-0", "process_start", None);
        call.arguments = serde_json::json!({"command": "sleep 1"});
        assert!(call_matches_action(&[], &start_action, &call, &mcp));

        // An MCP server's summary is a semantic argument, not display text.
        let server = Id::new();
        start_action.server = Some(server);
        start_action.tool = "search".to_owned();
        start_action.arguments = serde_json::json!({"query": "docs", "summary": "one"});
        call.server = Some(server);
        call.tool = "search".to_owned();
        call.arguments = serde_json::json!({"query": "docs", "summary": "two"});
        assert!(!call_matches_action(&[], &start_action, &call, &mcp));
        call.arguments = serde_json::json!({"query": "docs", "summary": "one"});
        assert!(call_matches_action(&[], &start_action, &call, &mcp));
    }

    #[test]
    fn a_resumed_approval_ignores_a_changed_builtin_summary_but_not_mcp_arguments() {
        fn resume_with_approval(
            tool: &str,
            server: Option<Id>,
            call_arguments: serde_json::Value,
            approval_arguments: serde_json::Value,
        ) -> Result<neha_loop::Resume, String> {
            let mut run = run();
            run.status = RunStatus::Waiting;
            let approval_id = Id::new();
            let action_id = Id::new();
            run.approval = Some(approval_id);
            let mut call = recorded_call("call-0", tool, None);
            call.server = server;
            call.arguments = call_arguments;
            let id = run.id;
            let mut state = state_with(run.clone(), vec![reply(id, 1, vec![call])]);
            let approval: neha_record::state::ApprovalView =
                serde_json::from_value(serde_json::json!({
                    "approval": approval_id,
                    "run": id,
                    "bot": run.bot,
                    "computer": Id::new(),
                    "chat": run.chat,
                    "acting": run.acting,
                    "action": action_id,
                    "index": 0,
                    "step": 1,
                    "call": "call-0",
                    "tool": tool,
                    "arguments": approval_arguments,
                    "summary": "shell: pwd",
                    "reason": "rule",
                    "ambiguous": false,
                    "rule": null,
                    "lasting_scope": null,
                    "server": server,
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                    "grant_folder": null,
                    "cwd": null,
                    "cautions": [],
                    "decided": true,
                    "seq": "0",
                }))
                .expect("a valid approval view");
            state.cold_mut().push_approval(approval);
            let mcp = McpCatalog::build(Vec::new());
            let snapshot = HistorySnapshot::from_state(
                neha_record::store::read::HistoryRequest {
                    run: id,
                    chat: run.chat,
                    thread: None,
                    group: false,
                    bot: run.bot,
                    acting: run.acting,
                    after: Seq::ZERO,
                    cutoff: run.seq,
                    run_seq: run.seq,
                    subagent: None,
                    message_ids: Vec::new(),
                    run_ids: Vec::new(),
                    include_subagent_catalog: false,
                },
                &state,
            );
            let input = RecoveryInput {
                history: Vec::new(),
                history_cursors: Vec::new(),
                snapshot,
                mcp: &mcp,
            };
            prepare_resume(&state, &run, input, &HashMap::new())
                .map(|(_, _, resume, _)| resume)
                .map_err(|error| error.to_string())
        }

        let resume = resume_with_approval(
            "shell",
            None,
            serde_json::json!({"command": "pwd"}),
            serde_json::json!({"command": "pwd", "summary": "checking pwd"}),
        )
        .expect("a changed built-in summary still names the approved call");
        assert_eq!(resume.from, 0);
        assert!(resume.approved_action.is_some());

        assert!(
            resume_with_approval(
                "search",
                Some(Id::new()),
                serde_json::json!({"query": "docs", "summary": "same summary"}),
                serde_json::json!({"query": "docs", "summary": "same summary"}),
            )
            .is_ok(),
            "an MCP approval resumes when its arguments match exactly"
        );
        assert!(
            resume_with_approval(
                "search",
                Some(Id::new()),
                serde_json::json!({"query": "docs", "summary": "new summary"}),
                serde_json::json!({"query": "docs", "summary": "old summary"}),
            )
            .is_err(),
            "an MCP summary is part of the approved arguments"
        );
    }
    #[test]
    fn an_edited_outgoing_draft_action_matches_its_original_recorded_call() {
        let mcp = McpCatalog::build(Vec::new());
        let action_id = Id::new();
        let mut edited = action(
            "run_skill_script",
            true,
            ActionStatusRecorded::Succeeded,
            "sent",
        );
        edited.id = action_id;
        edited.skill = Some(Id::new());
        edited.script = Some("mail-send.sh".to_owned());
        edited.script_sha256 = Some("a".repeat(64));
        edited.arguments = serde_json::json!({
            "skill": "email",
            "script": "mail-send.sh",
            "arguments": [
                "--to", "new@example.com",
                "--subject", "New",
                "--body", "Edited body",
            ],
        });
        let mut call = recorded_call("call-0", "run_skill_script", None);
        call.arguments = serde_json::json!({
            "skill": "email",
            "script": "mail-send.sh",
            "arguments": [
                "--to", "old@example.com",
                "--subject", "Old",
                "--body", "Old body",
            ],
        });
        let approval: neha_record::state::ApprovalView =
            serde_json::from_value(serde_json::json!({
                "approval": Id::new(),
                "run": Id::new(),
                "bot": Id::new(),
                "computer": Id::new(),
                "chat": Id::new(),
                "acting": Id::new(),
                "action": action_id,
                "index": 0,
                "step": 1,
                "call": "call-0",
                "tool": "run_skill_script",
                "arguments": call.arguments,
                "summary": "email: mail-send.sh",
                "reason": "rule",
                "ambiguous": false,
                "rule": null,
                "lasting_scope": null,
                "server": null,
                "skill": edited.skill,
                "script": "mail-send.sh",
                "script_sha256": "a".repeat(64),
                "grant_folder": null,
                "cwd": null,
                "cautions": [],
                "decided": true,
                "expires_at": null,
                "outgoing_draft": {
                    "source": "email",
                    "kind": "email",
                    "values": {
                        "to": "old@example.com",
                        "subject": "Old",
                        "body": "Old body",
                    },
                    "binding": {
                        "flags": {
                            "to": "--to",
                            "subject": "--subject",
                            "body": "--body",
                        }
                    }
                },
                "decided_outgoing_draft": {
                    "to": "new@example.com",
                    "subject": "New",
                    "body": "Edited body",
                },
                "seq": "0",
            }))
            .expect("a decided outgoing draft approval");
        let approvals = vec![approval];
        assert!(
            call_matches_action(&approvals, &edited, &call, &mcp),
            "the edited action matches its original call through the final draft"
        );
        // Any argument the binding did not declare still keeps strict matching.
        edited.arguments["arguments"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!("--unexpected"));
        assert!(!call_matches_action(&approvals, &edited, &call, &mcp));
        let mut unedited = action(
            "run_skill_script",
            true,
            ActionStatusRecorded::Succeeded,
            "sent",
        );
        unedited.skill = edited.skill;
        unedited.script = edited.script.clone();
        unedited.arguments = call.arguments.clone();
        assert!(call_matches_action(&approvals, &unedited, &call, &mcp));
    }

    #[test]
    fn edited_outgoing_draft_recovers_resumes_and_reads_when_hot_approvals_are_evicted() {
        let mcp = McpCatalog::build(Vec::new());
        let skill = Id::new();
        let edited_action_id = Id::new();
        let waiting_action_id = Id::new();

        let mut edited_action = action(
            "run_skill_script",
            true,
            ActionStatusRecorded::Succeeded,
            "sent edited draft",
        );
        edited_action.id = edited_action_id;
        edited_action.step = 1;
        edited_action.skill = Some(skill);
        edited_action.script = Some("mail-send.sh".to_owned());
        edited_action.script_sha256 = Some("a".repeat(64));
        edited_action.arguments = serde_json::json!({
            "skill": "email",
            "script": "mail-send.sh",
            "arguments": [
                "--to", "new@example.com",
                "--subject", "New",
                "--body", "Edited body",
            ],
        });

        let mut original_call = recorded_call("call-draft", "run_skill_script", None);
        original_call.arguments = serde_json::json!({
            "skill": "email",
            "script": "mail-send.sh",
            "arguments": [
                "--to", "old@example.com",
                "--subject", "Old",
                "--body", "Old body",
            ],
        });
        let second_call = recorded_call("call-shell", "shell", None);

        let mut base_run = run();
        base_run.actions = vec![edited_action.clone()];
        let run_id = base_run.id;

        let edited_approval: neha_record::state::ApprovalView =
            serde_json::from_value(serde_json::json!({
                "approval": Id::new(),
                "run": run_id,
                "bot": base_run.bot,
                "computer": Id::new(),
                "chat": base_run.chat,
                "acting": base_run.acting,
                "action": edited_action_id,
                "index": 0,
                "step": 1,
                "call": "call-draft",
                "tool": "run_skill_script",
                "arguments": original_call.arguments,
                "summary": "email: mail-send.sh",
                "reason": "rule",
                "ambiguous": false,
                "rule": null,
                "lasting_scope": null,
                "server": null,
                "skill": skill,
                "script": "mail-send.sh",
                "script_sha256": "a".repeat(64),
                "grant_folder": null,
                "cwd": null,
                "cautions": [],
                "decided": true,
                "expires_at": null,
                "outgoing_draft": {
                    "source": "email",
                    "kind": "email",
                    "values": {
                        "to": "old@example.com",
                        "subject": "Old",
                        "body": "Old body",
                    },
                    "binding": {
                        "flags": {
                            "to": "--to",
                            "subject": "--subject",
                            "body": "--body",
                        }
                    }
                },
                "decided_outgoing_draft": {
                    "to": "new@example.com",
                    "subject": "New",
                    "body": "Edited body",
                },
                "seq": "0",
            }))
            .expect("a decided outgoing draft approval");

        let waiting_approval: neha_record::state::ApprovalView =
            serde_json::from_value(serde_json::json!({
                "approval": Id::new(),
                "run": run_id,
                "bot": base_run.bot,
                "computer": Id::new(),
                "chat": base_run.chat,
                "acting": base_run.acting,
                "action": waiting_action_id,
                "index": 1,
                "step": 1,
                "call": "call-shell",
                "tool": "shell",
                "arguments": second_call.arguments,
                "summary": "shell: pwd",
                "reason": "rule",
                "ambiguous": false,
                "rule": null,
                "lasting_scope": null,
                "server": null,
                "skill": null,
                "script": null,
                "script_sha256": null,
                "grant_folder": null,
                "cwd": null,
                "cautions": [],
                "decided": true,
                "expires_at": null,
                "seq": "1",
            }))
            .expect("a decided second approval");

        let state = state_with(
            base_run.clone(),
            vec![reply(
                run_id,
                1,
                vec![original_call.clone(), second_call.clone()],
            )],
        );
        assert!(
            state.cold_snapshot().approvals.is_empty(),
            "the cold snapshot approvals are intentionally empty to simulate eviction"
        );

        let build_input = || {
            let snapshot = HistorySnapshot::from_state(
                neha_record::store::read::HistoryRequest {
                    run: run_id,
                    chat: base_run.chat,
                    thread: None,
                    group: false,
                    bot: base_run.bot,
                    acting: base_run.acting,
                    after: Seq::ZERO,
                    cutoff: base_run.seq,
                    run_seq: base_run.seq,
                    subagent: None,
                    message_ids: Vec::new(),
                    run_ids: Vec::new(),
                    include_subagent_catalog: false,
                },
                &state,
            );
            RecoveryInput {
                history: Vec::new(),
                history_cursors: Vec::new(),
                snapshot,
                mcp: &mcp,
            }
        };

        let sql_approvals = vec![edited_approval.clone(), waiting_approval];

        // 1. prepare_resume_with replays the edited call from SQL approvals even with empty state.approvals.
        let (messages, _, resume, _) = prepare_resume_with(
            &state,
            &base_run,
            &sql_approvals,
            &[],
            build_input(),
            &HashMap::new(),
        )
        .expect("prepare_resume_with matches edited outgoing draft via SQL approvals");
        assert_eq!(resume.from, 1);
        assert_eq!(resume.approved_action, Some(waiting_action_id));
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content.as_deref(), Some("sent edited draft"));

        // 2. prepare_recovery_with replays the edited call from SQL approvals even with empty state.approvals.
        let RecoveryPlan::Continue(plan) = prepare_recovery_with(
            &state,
            &base_run,
            &sql_approvals,
            build_input(),
            &HashMap::new(),
        )
        .expect("prepare_recovery_with matches edited outgoing draft via SQL approvals") else {
            panic!("expected Continue plan");
        };
        let rec_resume = plan.resume.expect("recovery builds a Resume");
        assert_eq!(rec_resume.from, 1);
        assert_eq!(plan.history.len(), 1);
        assert_eq!(
            plan.history[0].content.as_deref(),
            Some("sent edited draft")
        );

        // 3. recorded_call_result_with reads back the edited call's result with empty state.approvals.
        let live = recorded_call_result_with(&state, &sql_approvals, run_id, &mcp, "call-draft")
            .expect("recorded_call_result_with succeeds via SQL approvals")
            .expect("the edited call result is found");
        assert_eq!(live.text, "sent edited draft");

        // 4. Negative mismatch: without the matching SQL approval (or when the action carries
        //    an undeclared extra argument), all three entry points fail closed.
        assert!(
            prepare_resume_with(&state, &base_run, &[], &[], build_input(), &HashMap::new())
                .is_err(),
            "missing approval fails closed on resume"
        );
        assert!(
            prepare_recovery_with(&state, &base_run, &[], build_input(), &HashMap::new()).is_err(),
            "missing approval fails closed on recovery"
        );
        assert!(
            recorded_call_result_with(&state, &[], run_id, &mcp, "call-draft").is_err(),
            "missing approval fails closed on live result read"
        );

        let mut tampered_run = base_run.clone();
        tampered_run.actions[0].arguments["arguments"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!("--unexpected"));
        let tampered_state = state_with(
            tampered_run.clone(),
            vec![reply(run_id, 1, vec![original_call, second_call])],
        );
        assert!(
            prepare_recovery_with(
                &tampered_state,
                &tampered_run,
                &sql_approvals,
                build_input(),
                &HashMap::new(),
            )
            .is_err(),
            "tampered arguments outside the draft binding must still fail closed"
        );
        assert!(
            recorded_call_result_with(&tampered_state, &sql_approvals, run_id, &mcp, "call-draft")
                .is_err(),
            "tampered arguments must also fail closed on live result read"
        );
    }
    #[test]
    fn recovery_continues_a_steered_step_after_a_zero_tool_call_step() {
        let mut run = run();
        run.steps = vec![StepView {
            index: 1,
            usage: None,
            tool_calls: 0,
            skipped: Vec::new(),

            web_activities: Vec::new(),
        }];
        let id = run.id;
        let steer_id = Id::new();
        let steer_message: neha_record::state::MessageView =
            serde_json::from_value(serde_json::json!({
                "id": steer_id,
                "chat": run.chat,
                "author": {"kind": "user", "id": run.acting},
                "acting": null,
                "text": "check the subagent detail before stopping",
                "file": null,
                "at": neha::time::Timestamp::now(),
                "seq": "1",
                "run": null,
            }))
            .expect("a valid steer MessageView");
        let mut step_one = reply(id, 1, Vec::new());
        step_one.content = Some("step one prose".to_owned());
        let mut step_two = reply(
            id,
            2,
            vec![recorded_call(
                "call-list",
                neha_loop::tools::SUBAGENT_LIST,
                None,
            )],
        );
        step_two.consumed_steers = vec![steer_id];

        let mut state = state_with(run.clone(), vec![step_one.clone(), step_two]);
        state.run_steers.insert(id, vec![steer_id]);
        state.cold_mut().push_message(steer_message.clone());

        let mcp = McpCatalog::build(Vec::new());
        let build_input = |state: &neha_record::state::ReplayState| {
            let snapshot = HistorySnapshot::from_state(
                neha_record::store::read::HistoryRequest {
                    run: id,
                    chat: run.chat,
                    thread: None,
                    group: false,
                    bot: run.bot,
                    acting: run.acting,
                    after: Seq::ZERO,
                    cutoff: run.seq,
                    run_seq: run.seq,
                    subagent: None,
                    message_ids: vec![steer_id],
                    run_ids: Vec::new(),
                    include_subagent_catalog: false,
                },
                state,
            );
            RecoveryInput {
                history: Vec::new(),
                history_cursors: Vec::new(),
                snapshot,
                mcp: &mcp,
            }
        };

        let plan = prepare_recovery(&state, &run, build_input(&state), &HashMap::new())
            .expect("a steered step 2 with tool calls recovers instead of finalizing step 1");
        let RecoveryPlan::Continue(plan) = plan else {
            panic!("expected Continue for step 2, got Final");
        };
        assert_eq!(plan.next_step, 2);
        let resume = plan.resume.expect("step 2 builds a Resume");
        assert_eq!(resume.step, 2);
        assert_eq!(resume.calls.len(), 1);
        assert_eq!(resume.calls[0].call, "call-list");

        // A steered step 2 that already produced final prose also wins over step 1.
        let mut step_two_final = reply(id, 2, Vec::new());
        step_two_final.content = Some("steered final answer".to_owned());
        step_two_final.consumed_steers = vec![steer_id];
        let mut final_state = state_with(run.clone(), vec![step_one, step_two_final]);
        final_state.run_steers.insert(id, vec![steer_id]);
        final_state.cold_mut().push_message(steer_message);

        let plan = prepare_recovery(
            &final_state,
            &run,
            build_input(&final_state),
            &HashMap::new(),
        )
        .expect("a steered step 2 with final prose recovers with step 2's answer");
        let RecoveryPlan::Final {
            text,
            succeeded,
            record_step,
            ..
        } = plan
        else {
            panic!("expected Final for step 2 prose");
        };
        assert!(succeeded);
        assert_eq!(text, "steered final answer");
        assert_eq!(record_step, Some(2));
    }
    #[test]
    fn restart_step_closure_appends_skipped_calls_and_rejects_unknown_prior_actions() {
        let mut run = run();
        let id = run.id;
        let finished = action(
            neha_loop::tools::SHELL,
            true,
            ActionStatusRecorded::Succeeded,
            "ok",
        );
        let mut unfinished =
            restart_closed_action(neha_loop::tools::SHELL, RESTART_UNKNOWN_TIER2_MARKER, false);
        unfinished.error = None;
        run.actions = vec![finished.clone(), unfinished.clone()];
        let state = state_with(
            run.clone(),
            vec![reply(
                id,
                1,
                vec![
                    recorded_call("call-0", neha_loop::tools::SHELL, None),
                    recorded_call("call-1", neha_loop::tools::SHELL, None),
                    recorded_call("call-2", neha_loop::tools::SHELL, None),
                ],
            )],
        );
        let mcp = McpCatalog::build(Vec::new());
        let plan = plan_restart_step_closure(&state, &run, &[], &mcp)
            .expect("the unfinished action closes the step");
        assert_eq!(plan.skipped.len(), 1);
        assert_eq!(plan.skipped[0].call, "call-2");
        assert_eq!(plan.skipped[0].index, Some(2));
        assert_eq!(plan.skipped[0].text, RESTART_SKIPPED_CALL_TEXT);

        // A prior completed action that is itself Unknown is not safe history.
        let mut prior_unknown = action(
            neha_loop::tools::SHELL,
            true,
            ActionStatusRecorded::Unknown,
            "closed",
        );
        prior_unknown.error = Some(RESTART_UNKNOWN_TIER2_MARKER.to_owned());
        run.actions = vec![prior_unknown, unfinished];
        let state = state_with(
            run.clone(),
            vec![reply(
                id,
                1,
                vec![
                    recorded_call("call-0", neha_loop::tools::SHELL, None),
                    recorded_call("call-1", neha_loop::tools::SHELL, None),
                ],
            )],
        );
        assert!(
            plan_restart_step_closure(&state, &run, &[], &mcp).is_none(),
            "a prior Unknown action must not be replayed as clean history"
        );
    }

    #[test]
    fn a_restart_closed_first_step_does_not_allow_a_lost_computer_second_step() {
        let mut run = run();
        let id = run.id;
        let mut first = action(
            neha_loop::tools::SHELL,
            true,
            ActionStatusRecorded::Unknown,
            "closed body",
        );
        first.error = Some(RESTART_UNKNOWN_TIER2_MARKER.to_owned());
        let mut lost = action(
            neha_loop::tools::SHELL,
            true,
            ActionStatusRecorded::Unknown,
            "",
        );
        lost.step = 2;
        lost.error = Some("the Computer went offline".to_owned());
        run.actions = vec![first, lost];
        run.steps = vec![StepView {
            index: 1,
            usage: None,
            tool_calls: 1,
            skipped: Vec::new(),
            web_activities: Vec::new(),
        }];
        let state = state_with(
            run.clone(),
            vec![
                reply(
                    id,
                    1,
                    vec![recorded_call("call-0", neha_loop::tools::SHELL, None)],
                ),
                reply(
                    id,
                    2,
                    vec![recorded_call("call-1", neha_loop::tools::SHELL, None)],
                ),
            ],
        );
        let mcp = McpCatalog::build(Vec::new());
        let Err(error) = prepare_recovery(
            &state,
            &run,
            recovery_input(&state, &run, &mcp),
            &HashMap::new(),
        ) else {
            panic!("a lostComputer Unknown in step 2 stays rejected");
        };
        assert!(error.contains("unknown"), "{error}");
        let Err(error) = prepare_resume(
            &state,
            &run,
            recovery_input(&state, &run, &mcp),
            &HashMap::new(),
        ) else {
            panic!("resume must reject the lostComputer Unknown in step 2");
        };
        assert!(matches!(error, BotError::Internal), "{error:?}");
    }

    #[test]
    fn resume_requires_the_restart_closed_step_to_be_recorded() {
        let mut run = run();
        let id = run.id;
        let mut closed = action(
            neha_loop::tools::SHELL,
            true,
            ActionStatusRecorded::Unknown,
            "closed body",
        );
        closed.step = 2;
        closed.error = Some(RESTART_UNKNOWN_TIER2_MARKER.to_owned());
        run.actions = vec![closed];
        run.steps = vec![
            StepView {
                index: 1,
                usage: None,
                tool_calls: 0,
                skipped: Vec::new(),
                web_activities: Vec::new(),
            },
            StepView {
                index: 3,
                usage: None,
                tool_calls: 0,
                skipped: Vec::new(),
                web_activities: Vec::new(),
            },
        ];
        let state = state_with(
            run.clone(),
            vec![reply(
                id,
                2,
                vec![recorded_call("call-0", neha_loop::tools::SHELL, None)],
            )],
        );
        let mcp = McpCatalog::build(Vec::new());
        let error = prepare_resume(
            &state,
            &run,
            recovery_input(&state, &run, &mcp),
            &HashMap::new(),
        )
        .expect_err("a marker action outside the recorded steps cannot resume");
        assert!(matches!(error, BotError::Internal), "{error:?}");
    }

    #[test]
    fn prepare_recovery_rejects_non_restart_unknown_or_unfinished_completed_steps() {
        let mcp = McpCatalog::build(Vec::new());
        for (finished, error, expected) in [
            (
                true,
                Some("the Computer went offline"),
                "did not finish cleanly",
            ),
            (false, None, "did not finish cleanly"),
        ] {
            let mut run = run();
            let id = run.id;
            let mut completed = action(
                neha_loop::tools::SHELL,
                finished,
                ActionStatusRecorded::Unknown,
                "body",
            );
            completed.error = error.map(str::to_owned);
            run.actions = vec![completed];
            run.steps = vec![StepView {
                index: 1,
                usage: None,
                tool_calls: 1,
                skipped: Vec::new(),
                web_activities: Vec::new(),
            }];
            let state = state_with(
                run.clone(),
                vec![reply(
                    id,
                    1,
                    vec![recorded_call("call-0", neha_loop::tools::SHELL, None)],
                )],
            );
            let Err(message) = prepare_recovery(
                &state,
                &run,
                recovery_input(&state, &run, &mcp),
                &HashMap::new(),
            ) else {
                panic!("a malformed completed step must be rejected");
            };
            assert!(message.contains(expected), "{message}");
        }
    }
}
