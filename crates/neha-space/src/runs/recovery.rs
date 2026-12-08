//! Pure recovery planning for interrupted Runs.
//!
//! The record is authoritative: completed steps replay their Messages and
//! results, an unfinished step resumes at its first call without recorded
//! evidence, and an action that started but never returned is never run twice.
//! Model execution and queue-side writes stay outside this module.

use std::collections::HashMap;

use neha::id::Id;
use neha::record::ActionStatus as RecordedActionStatus;
use neha_computer::Picture;
use neha_loop::{RecordedCall as LoopCall, Resume, call_id};
use serde_json::json;

use crate::runs::{ContinuePlan, RecoveryPlan};
use crate::server::ApiError;
use crate::state::{State, StateCollections as _};
use crate::store::ProjectedStore;
use crate::store::read::HistorySnapshot;

/// The read-only MCP catalog query a recovery replay needs.
///
/// The caller owns the catalog and supplies this query so recovery planning
/// does not depend on the command surface. Recovery keeps the recorded-name
/// precedence and deterministic fallback in [`recorded_model_name`].
pub(crate) trait RecordedToolNames: Send + Sync {
    /// Returns the Model-facing name for one server tool, when the catalog
    /// still offers it.
    fn model_name(&self, server: Id, tool: &str) -> Option<&str>;
}

/// The caller-built, read-only inputs one recovery plan replays.
pub(crate) struct RecoveryInput<'a> {
    /// The Chat history projected from the same SQL snapshot as recovery's
    /// steer Messages and Subagent results.
    pub(crate) history: Vec<neha_loop::Message>,
    pub(crate) snapshot: HistorySnapshot,
    /// The catalog query used to name recorded server calls.
    pub(crate) mcp: &'a dyn RecordedToolNames,
}

/// Returns whether a recorded call runs a memory tool.
///
/// A memory call is a record operation, not an action: the record keeps the
/// entry it wrote and none of the started or finished action events. A
/// server's tool may share a built-in name, and the record keeps its server,
/// so only a call with no server is the loop's own.
pub(crate) fn is_memory_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_memory(&call.tool)
}

/// Returns whether a recorded call writes the run's plan.
///
/// A plan write is a record operation, not an action: the record keeps the
/// list it wrote and none of the started or finished action events. A
/// server's tool may share a built-in name, and the record keeps its server,
/// so only a call with no server is the loop's own.
pub(crate) fn is_plan_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_plan(&call.tool)
}

/// Returns whether a recorded call runs a Vault tool.
///
/// A Vault call is a record operation by the Space, not an action: the record
/// keeps its answer and none of the started or finished action events. A
/// server's tool may share a built-in name, and the record keeps its server,
/// so only a call with no server is the loop's own.
fn is_vault_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_vault(&call.tool)
}

/// Returns whether a recorded call asks the User a Question.
fn is_question_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_question(&call.tool)
}
/// Returns whether a recorded call manages the Conversation's Subagents.
fn is_subagent_call(call: &neha::record::RecordedCall) -> bool {
    call.server.is_none() && neha_loop::tools::is_subagent(&call.tool)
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
            let child = super::recorder::subagent_run_id(run, step, &call.call);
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
            super::recorder::snapshot_subagent_list_answer(
                snapshot,
                parent.bot,
                parent.chat,
                parent.acting,
                run,
                subagent,
            )
        }
        neha_loop::tools::SubagentCall::Stop { subagent } => {
            match super::recorder::snapshot_subagent_latest_run(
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
            let child = super::recorder::subagent_run_id(run, step, &call.call);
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

/// Whether one in-flight Subagent call already has its effect in the record.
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
            .run(super::recorder::subagent_run_id(run, step, &call.call))
            .is_some(),
        neha_loop::tools::SubagentCall::List { .. } => true,
        neha_loop::tools::SubagentCall::Stop { subagent } => {
            super::recorder::snapshot_subagent_latest_run(
                snapshot,
                parent.bot,
                parent.chat,
                parent.acting,
                run,
                subagent,
            )
            .is_some_and(|view| {
                matches!(
                    view.status,
                    neha::record::RunStatus::Succeeded
                        | neha::record::RunStatus::Failed
                        | neha::record::RunStatus::Cancelled
                )
            })
        }
        neha_loop::tools::SubagentCall::Send { .. } => snapshot
            .run(super::recorder::subagent_run_id(run, step, &call.call))
            .is_some(),
    }
}

/// Returns the answer the Model reads for one replayed plan call.
///
/// A successful plan call's answer is derived from the list the record keeps.
/// A refused call recorded no plan, and the record's reply keeps the refusal
/// the Model read.
fn replayed_plan_answer(
    state: &State,
    run: Id,
    step: u32,
    call: &neha::record::RecordedCall,
) -> Result<String, String> {
    if let Some(entries) = state.plan_write(run, step, &call.call) {
        return Ok(neha_loop::tools::plan_output(entries));
    }

    call.refused
        .clone()
        .ok_or_else(|| format!("step {step} lost the plan of a call"))
}

/// The text the Model reads for a memory call whose answer a record written
/// before `neha.memory.answered` does not keep.
///
/// The record now keeps every memory tool answer; this stand-in only covers an
/// old record, so a replay stays possible without inventing a result.
pub(crate) const REPLAYED_MEMORY_RESULT: &str =
    "the memory tool ran; its result is not kept in the record";

/// Returns the answer the Model reads for one replayed memory call.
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
    run: Id,
    step: u32,
    call: &neha::record::RecordedCall,
) -> String {
    state
        .question_answer(run, step, &call.call)
        .or_else(|| call.refused.clone())
        .unwrap_or_else(|| "the Question has no recorded answer".to_owned())
}

pub(crate) fn allows_silent(state: &State, run: &crate::state::RunView) -> bool {
    run.allow_silent || state.run_may_finish_silently(run.id)
}

/// Whether one never-returned action can be checked from a file.
///
/// Only a Computer write has an effect the Space can check from outside; a
/// server's tool or a skill's script has no file the Space may trust.
pub(crate) fn a_write_can_be_verified(action: &crate::state::ActionView) -> bool {
    action.tool == neha_loop::tools::WRITE_FILE && action.server.is_none() && action.skill.is_none()
}

/// Appends one completed step's assistant Message and tool results to a replay.
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_replay(
    state: &State,
    snapshot: &HistorySnapshot,
    run: Id,
    history: &mut Vec<neha_loop::Message>,
    step: u32,
    reply: &neha::record::RunReply,
    actions: &[&crate::state::ActionView],
    skipped: &[neha::record::SkippedCall],
    mcp: &dyn RecordedToolNames,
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
        history.push(neha_loop::Message::user(
            crate::runs::snapshot_message_text(snapshot, state, view),
        ));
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
    snapshot: &HistorySnapshot,
    run: Id,
    history: &mut Vec<neha_loop::Message>,
    step: u32,
    calls: &[neha::record::RecordedCall],
    actions: &[&crate::state::ActionView],
    skipped: &[neha::record::SkippedCall],
    mcp: &dyn RecordedToolNames,
    pictures: &HashMap<String, Picture>,
) -> Result<(), String> {
    let mut actions = actions.iter();
    let mut skipped: Vec<&neha::record::SkippedCall> = skipped.iter().collect();
    for (index, call) in calls.iter().enumerate() {
        let position = u32::try_from(index).unwrap_or(u32::MAX);
        // A call the resumed step recorded as skipped never ran: the Model
        // read the skip text, and the step's action list does not name it.
        // The skip answers the call at its position, so duplicate call
        // identifiers cannot pair one skip with another call.
        if let Some(at) = skipped
            .iter()
            .position(|skip| skip.answers(position, &call.call))
        {
            let skip = skipped.remove(at);
            history.push(neha_loop::Message::tool_result(
                call_id(&call.call, step, index),
                skip.text.clone(),
            ));
            continue;
        }
        if is_memory_call(call) {
            history.push(neha_loop::Message::tool_result(
                call_id(&call.call, step, index),
                replayed_memory_answer(state, run, step, call),
            ));
            continue;
        }
        if is_plan_call(call) {
            // A plan call from before the tool existed ran as an unknown
            // Computer action: the record keeps its refusal and the failed
            // action the loop started. Consume that action so the results the
            // step recorded still line up; the answer stays the failure.
            let historical = call.refused.is_some()
                && actions.as_slice().first().is_some_and(|action| {
                    call_matches_action(action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
            if historical {
                let action = actions.next().expect("the matching action is next");
                history.push(neha_loop::Message::tool_result(
                    call_id(&call.call, step, index),
                    action_result_text(action),
                ));
                continue;
            }
            history.push(neha_loop::Message::tool_result(
                call_id(&call.call, step, index),
                replayed_plan_answer(state, run, step, call)?,
            ));
            continue;
        }
        // A Vault call that finished has its recorded answer; a call without
        // one is the call the resumed step continues at.
        if is_vault_call(call) {
            // A refusal recorded before the Vault tool existed ran as an
            // unknown Computer action: the record keeps the refusal and the
            // failed Action the loop started. Consume that action so the
            // results the step recorded still line up; the answer is its
            // failure.
            let historical = call.refused.is_some()
                && actions.as_slice().first().is_some_and(|action| {
                    call_matches_action(action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
            if historical {
                let action = actions.next().expect("the matching action is next");
                history.push(neha_loop::Message::tool_result(
                    call_id(&call.call, step, index),
                    action_result_text(action),
                ));
                continue;
            }
            history.push(neha_loop::Message::tool_result(
                call_id(&call.call, step, index),
                replayed_vault_answer(state, run, step, call),
            ));
            continue;
        }
        if is_question_call(call) {
            history.push(neha_loop::Message::tool_result(
                call_id(&call.call, step, index),
                replayed_question_answer(state, run, step, call),
            ));
            continue;
        }
        if is_subagent_call(call) {
            history.push(neha_loop::Message::tool_result(
                call_id(&call.call, step, index),
                replayed_subagent_answer(state, snapshot, run, step, call)?,
            ));
            continue;
        }
        let Some(action) = actions.next() else {
            return Err(format!("step {step} lost the result of a call"));
        };
        if !call_matches_action(action, call, mcp) {
            return Err(format!("step {step}'s calls do not match its results"));
        }
        // A picture the action made travels with its result, as it did when
        // the Model first read the live result. The map holds only pictures
        // verified against the digest the record names, and it is empty when
        // the run's Model cannot read images, so the text travels alone then.
        let picture = action
            .image
            .as_deref()
            .and_then(|digest| pictures.get(digest))
            .cloned();
        history.push(neha_loop::Message::tool_result_with_picture(
            call_id(&call.call, step, index),
            action_result_text(action),
            picture,
        ));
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
    Ok(())
}

/// The text the Model reads for one finished action.
///
/// The same rule the loop uses when it records a result: a successful action
/// yields its output, and a failed one yields its reason with any extra output
/// after it.
fn action_result_text(action: &crate::state::ActionView) -> String {
    match action.status {
        RecordedActionStatus::Succeeded => action.output.clone(),
        RecordedActionStatus::Failed
        | RecordedActionStatus::TimedOut
        | RecordedActionStatus::Unknown => {
            let reason = action
                .error
                .clone()
                .unwrap_or_else(|| "the action failed".to_owned());
            if action.output.trim() == reason.trim() {
                reason
            } else {
                format!("{reason}\n{}", action.output)
            }
        }
    }
}

/// The name the Model used for one recorded call.
///
/// A server's tool is in the record by its server and its original name; the
/// Model used the name the Space formed when it offered it, which the record
/// keeps next to the identity. A tool the server no longer offers keeps that
/// name, so the conversation still reads the same; an older record that kept
/// no name gets a syntactic name no run offers, and the run refuses it.
pub(crate) fn recorded_model_name(
    mcp: &dyn RecordedToolNames,
    call: &neha::record::RecordedCall,
) -> String {
    if let Some(server) = call.server {
        if let Some(name) = &call.model_name {
            return name.clone();
        }
        if let Some(name) = mcp.model_name(server, &call.tool) {
            return name.to_owned();
        }
        let digest = crate::blobs::digest(format!("{server}/{}", call.tool).as_bytes());
        return format!("mcp__unavailable__{}", &digest[..16]);
    }
    call.tool.clone()
}

/// Whether one recorded action is the result of one recorded call.
///
/// A call that ran names the server and the tool's original name; a call that
/// never ran names the tool the Model used.
fn call_matches_action(
    action: &crate::state::ActionView,
    call: &neha::record::RecordedCall,
    mcp: &dyn RecordedToolNames,
) -> bool {
    if action.arguments != call.arguments {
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
pub(crate) fn prepare_resume(
    state: &State,
    run: &crate::state::RunView,
    input: RecoveryInput<'_>,
    pictures: &HashMap<String, Picture>,
) -> Result<(Vec<neha_loop::Message>, Resume, neha::usage::Usage), ApiError> {
    let RecoveryInput {
        history: mut messages,
        snapshot,
        mcp,
    } = input;
    if run
        .actions
        .iter()
        .any(|action| action.status == RecordedActionStatus::Unknown)
    {
        return Err(ApiError::internal(
            "an action started and never returned; it cannot run again",
        ));
    }
    let replies = state.run_replies(run.id);
    let mut base_usage = neha::usage::Usage::default();
    let mut current = None;
    for recorded in replies {
        let actions: Vec<&crate::state::ActionView> = run
            .actions
            .iter()
            .filter(|action| action.step == recorded.step)
            .collect();
        if let Some(completed) = run.steps.iter().find(|step| step.index == recorded.step) {
            if completed.tool_calls as usize != recorded.calls.len() {
                return Err(ApiError::internal("a step's calls do not match its result"));
            }
            append_replay(
                state,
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
            .map_err(ApiError::internal)?;
            base_usage += recorded.usage.unwrap_or_default();
            continue;
        }
        if current.is_some() {
            return Err(ApiError::internal(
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
            let approval = state.approvals.iter().find(|approval| {
                approval.run == run.id
                    && approval.step == recorded.step
                    && approval.index == position
            });
            if approval.is_some_and(|approval| approval.expired) {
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
                return Err(ApiError::internal(
                    "the Question does not name its position's call",
                ));
            }
            if state.vault_requests.values().any(|request| {
                request.run == run.id
                    && request.step == recorded.step
                    && request.index == position
                    && (request.call != call.call
                        || call.tool != neha_loop::tools::REQUEST_CREDENTIAL
                        || call.server.is_some())
            }) {
                return Err(ApiError::internal(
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
                if state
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
                // A record written before memory answers keeps a stand-in.
                continue;
            } else if is_plan_call(call) {
                if state
                    .plan_write(run.id, recorded.step, &call.call)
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
                return Err(ApiError::internal("a plan call has no recorded result"));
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
                if state
                    .question_answer(run.id, recorded.step, &call.call)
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
                if after_wait {
                    from = index;
                    break;
                }
                return Err(ApiError::internal("a Subagent call has no recorded result"));
            } else if let Some(action) = remaining_actions.next() {
                if !call_matches_action(action, call, mcp) {
                    return Err(ApiError::internal(
                        "a step's calls do not match its results",
                    ));
                }
                continue;
            }

            if let Some(approval) = approval {
                if approval.decided == Some(true) {
                    if approval.tool != call.tool
                        || approval.server != call.server
                        || approval.arguments != call.arguments
                    {
                        return Err(ApiError::internal(
                            "the approval does not name its position's call",
                        ));
                    }
                    from = index;
                    approved_action = Some(approval.action);
                    handoff = approval.handoff;
                    break;
                }
                if approval.expired {
                    return Err(ApiError::internal(
                        "an expired approval has no recorded skip",
                    ));
                }
                return Err(ApiError::internal("a pending approval cannot resume a run"));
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
                    return Err(ApiError::internal(
                        "the Question does not name its position's call",
                    ));
                }
                if !question.pending() {
                    from = index;
                    break;
                }
                return Err(ApiError::internal("a pending Question cannot resume a run"));
            }
            let request = state.vault_requests.values().find(|request| {
                request.run == run.id && request.step == recorded.step && request.index == position
            });
            if let Some(request) = request {
                if request.call != call.call
                    || call.tool != neha_loop::tools::REQUEST_CREDENTIAL
                    || call.server.is_some()
                {
                    return Err(ApiError::internal(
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
                return Err(ApiError::internal(
                    "a pending credential request cannot resume a run",
                ));
            }
            if after_wait {
                from = index;
                break;
            }
            return Err(ApiError::internal(
                "a run step has a call with no recorded result",
            ));
        }
        current = Some((recorded, from, approved_action, handoff, skipped));
        break;
    }
    let (reply, from, approved_action, handoff, skipped) =
        current.ok_or_else(|| ApiError::internal("the run has no unfinished step to resume"))?;
    let actions: Vec<&crate::state::ActionView> = run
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
    .map_err(ApiError::internal)?;
    append_deliveries(
        &snapshot,
        reply.step,
        &mut messages,
        &reply.consumed_deliveries,
    )
    .map_err(ApiError::internal)?;
    append_results(
        state,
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
    .map_err(ApiError::internal)?;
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
    };

    Ok((messages, resume, base_usage))
}

/// Plans how one run this Space start found interrupted continues.
///
/// The record is replayed rather than guessed: a completed step becomes the
/// assistant Message with its calls and one tool result per action; the step in
/// flight becomes a `Resume` whose finished calls already have their results.
/// An action that started and never returned is *not* run again: a write can
/// be verified from its file, and anything else is refused as unresumable.
pub(crate) fn prepare_recovery(
    state: &State,
    run: &crate::state::RunView,
    input: RecoveryInput<'_>,
    pictures: &HashMap<String, Picture>,
) -> Result<RecoveryPlan, String> {
    let RecoveryInput {
        mut history,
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
        let actions: Vec<&crate::state::ActionView> = run
            .actions
            .iter()
            .filter(|action| action.step == step.index)
            .collect();
        append_replay(
            state,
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
    // the run's end, not before the Model called again.
    if let Some(last) = run.steps.last()
        && last.tool_calls == 0
        && state.unconsumed_steers(run.id).is_empty()
    {
        let reply = replies
            .iter()
            .find(|reply| reply.step == last.index)
            .ok_or_else(|| format!("step {} has no recorded reply", last.index))?;
        if reply.calls.is_empty() && !run.actions.iter().any(|action| action.step == last.index) {
            let content = reply.content.clone().unwrap_or_default();
            let silent = content.trim().is_empty() && allows_silent(state, run);
            return Ok(if content.trim().is_empty() && !silent {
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
            resume: None,
            base_usage,
            unknown: None,
        })));
    };

    if reply.calls.is_empty() {
        // The Model's final answer was recorded; the Space stopped before the
        // run's own end.
        let actions: Vec<&crate::state::ActionView> = run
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
            };
            return Ok(RecoveryPlan::Continue(Box::new(ContinuePlan {
                next_step,
                history,
                resume: Some(resume),
                base_usage,
                unknown: None,
            })));
        }
        let usage = base_usage + reply.usage.unwrap_or_default();
        let content = reply.content.clone().unwrap_or_default();
        let silent = content.trim().is_empty() && allows_silent(state, run);
        return Ok(if content.trim().is_empty() && !silent {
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

    let actions: Vec<&crate::state::ActionView> = run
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
            if state.memory_answer(run.id, next_step, &call.call).is_none() {
                from = index;
                break;
            }
            from = index + 1;
            continue;
        }
        // A refused plan call never wrote a plan, and its refusal is the
        // result the reply keeps; a successful one has the list it wrote.
        if is_plan_call(call) {
            if call.refused.is_some() {
                // A refusal recorded before the tool existed kept the failed
                // Action it ran as. Consume that action when the record holds
                // it, so the step's calls still line up with its results.
                let historical = action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
                if historical {
                    action_iter.next();
                }
                from = index + 1;
                continue;
            }
            if state.plan_write(run.id, next_step, &call.call).is_some() {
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
                    call_matches_action(action, call, mcp)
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
        if is_subagent_call(call) {
            if subagent_call_finished(state, &snapshot, run.id, next_step, call) {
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
        if !call_matches_action(action, call, mcp) {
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
    };
    Ok(RecoveryPlan::Continue(Box::new(ContinuePlan {
        next_step,
        history,
        resume: Some(resume),
        base_usage,
        unknown: None,
    })))
}

/// Loads one history snapshot and plans an interrupted Run from it.
pub(crate) async fn prepare_recovery_snapshot(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: &crate::state::RunView,
    mcp: &dyn RecordedToolNames,
    pictures: &HashMap<String, Picture>,
) -> Result<RecoveryPlan, String> {
    let (snapshot, state) = super::prompt::load_history_snapshot(store, state, run.id)
        .await
        .map_err(|error| error.to_string())?;
    let run = state
        .runs
        .get(&run.id)
        .cloned()
        .ok_or_else(|| "the Run is gone".to_owned())?;
    let history = if run.subagent.is_some() {
        super::prompt::subagent_history_from_snapshot(&snapshot, &run)
    } else {
        super::prompt::history_messages_from_snapshot(&snapshot, &state, Some(run.message))
    };
    let input = RecoveryInput {
        history,
        snapshot,
        mcp,
    };
    prepare_recovery(&state, &run, input, pictures)
}
