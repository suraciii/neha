//! Normalizes Model tool calls into the form the run and record share.

use std::collections::HashSet;

use serde_json::Value;

use crate::model::{ToolCall, ToolSpec};
use crate::tools;

use super::{LoopError, RecordedCall};

/// The largest raw tool-call arguments string a step event keeps whole.
const MAX_RECORDED_ARGUMENTS: usize = 128 * 1024;

/// One call of a step: whether it can run, and what the record keeps of it.
pub(super) struct StepCall {
    /// `Err` carries the refusal the Model is told; a resumed step keeps the
    /// one the record has.
    pub(super) parsed: Result<tools::Call, String>,
    pub(super) recorded: RecordedCall,
}

/// The calls of a Model reply as the step runs them.
pub(super) fn step_calls(
    step: u32,
    calls: &[ToolCall],
    offered: &[ToolSpec],
) -> Result<Vec<StepCall>, LoopError> {
    let calls: Vec<StepCall> = calls
        .iter()
        .enumerate()
        .map(|(index, call)| {
            // A Model cannot call a tool the run did not offer it, whatever
            // its reply names: the offer is the Space's decision. An unknown
            // name keeps the parser's own refusal.
            let parsed = match tools::parse(&call.name, &call.arguments) {
                Ok(_) if !offered.iter().any(|tool| tool.name == call.name) => Err(format!(
                    "the tool {:?} is not offered to this run",
                    call.name
                )),
                parsed => parsed,
            };
            StepCall {
                recorded: RecordedCall {
                    call: call_id(&call.id, step, index),
                    tool: call.name.clone(),
                    server: None,
                    tool_name: None,
                    arguments: recorded_arguments(&parsed, &call.arguments),
                    refused: parsed.as_ref().err().cloned(),
                },
                parsed,
            }
        })
        .collect();
    distinct_ids(&calls)?;
    Ok(calls)
}

/// The recorded calls of a resumed step as the step runs them.
pub(super) fn resumed_calls(
    calls: Vec<RecordedCall>,
    offered: &[ToolSpec],
) -> Result<Vec<StepCall>, LoopError> {
    let calls: Vec<StepCall> = calls
        .into_iter()
        .map(|recorded| {
            // A refused call stays refused. The record keeps its arguments as
            // JSON but not what made the Model's text fail to parse, so
            // parsing them again could let the call run.
            let parsed = match &recorded.refused {
                Some(refusal) => Err(refusal.clone()),
                // A tool the run offers no longer cannot run, whatever the
                // record of the reply says: the Space's decision now wins.
                None if !offered.iter().any(|tool| tool.name == recorded.tool) => Err(format!(
                    "the tool {:?} is not offered to this run",
                    recorded.tool
                )),
                None => tools::parse(&recorded.tool, &recorded.arguments.to_string()),
            };
            StepCall { parsed, recorded }
        })
        .collect();
    distinct_ids(&calls)?;
    Ok(calls)
}

/// Two calls of one step must not answer under one identifier, or nobody
/// could tell which result is whose once the run resumes.
fn distinct_ids(calls: &[StepCall]) -> Result<(), LoopError> {
    let mut seen = HashSet::new();
    for call in calls {
        if !seen.insert(call.recorded.call.as_str()) {
            return Err(LoopError::RepeatedCall(call.recorded.call.clone()));
        }
    }
    Ok(())
}

/// The calls of a resumed step as the Model wrote them.
pub(super) fn model_calls(calls: &[StepCall]) -> Vec<ToolCall> {
    calls
        .iter()
        .map(|call| ToolCall {
            id: call.recorded.call.clone(),
            name: call.recorded.tool.clone(),
            arguments: call.recorded.arguments.to_string(),
        })
        .collect()
}

/// Returns the identifier a tool result answers under.
///
/// The Model's own identifier when it gave a usable one, and
/// `call-<step>-<index>` otherwise. A provider may send a blank identifier;
/// tracing treats blank as absent, so the record and every tool result use
/// the same stable fallback. The rule depends on nothing else, so the Space
/// rebuilds a run's Messages from the record with the same identifiers.
#[must_use]
pub fn call_id(id: &str, step: u32, index: usize) -> String {
    if id.trim().is_empty() {
        format!("call-{step}-{index}")
    } else {
        id.to_owned()
    }
}

/// Whether a handoff resume must refuse this call before it observes.
///
/// Every input action is refused, and so is every `screen_act` batch: only the
/// built-in `screenshot` may satisfy the look the resumed run owes.
pub(super) fn refuses_before_observation(parsed: &Result<tools::Call, String>) -> bool {
    match parsed {
        Ok(tools::Call::Computer(neha_computer::Action::Screen { command })) => command.is_input(),
        Ok(tools::Call::Space(
            tools::SpaceCall::ScreenAct(_) | tools::SpaceCall::AppTypeSecret { .. },
        )) => true,
        _ => false,
    }
}

/// Whether a parsed call is a screen action that sends input.
///
/// The Computer's own `ScreenCommand` decides: a screenshot, the pointer's
/// position, and a wait observe the screen; every other screen command moves
/// the pointer, clicks, or types, and acts on the picture the Bot last saw.
/// A `screen_act` batch decides by its commands: one input action in it makes
/// the whole batch wait for a free screen. The same rule refuses an input
/// action after a handoff and tells the runtime that this action must wait.
pub(super) fn screen_input(parsed: &Result<tools::Call, String>) -> bool {
    match parsed {
        Ok(tools::Call::Computer(neha_computer::Action::Screen { command })) => command.is_input(),
        Ok(tools::Call::Space(tools::SpaceCall::ScreenAct(batch))) => {
            batch.commands.iter().any(|command| command.is_input())
        }
        Ok(tools::Call::Space(tools::SpaceCall::AppTypeSecret { .. })) => true,
        _ => false,
    }
}

/// What the record keeps of a call's arguments.
fn recorded_arguments(parsed: &Result<tools::Call, String>, raw: &str) -> Value {
    // A call that will run keeps its real arguments in the record.
    // Only a call that is refused may be summarized.
    if parsed.is_err() && raw.len() > MAX_RECORDED_ARGUMENTS {
        serde_json::json!({"truncated": true, "bytes": raw.len()})
    } else {
        serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
    }
}
