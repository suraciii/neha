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
                // A recorded legacy `load_mcp_tools` call still resumes under
                // the renamed `load_tools` loader the run offers now.
                None if !offered.iter().any(|tool| tool.name == recorded.tool)
                    && !legacy_loader_offered(&recorded.tool, offered) =>
                {
                    Err(format!(
                        "the tool {:?} is not offered to this run",
                        recorded.tool
                    ))
                }
                None => tools::parse(&recorded.tool, &recorded.arguments.to_string()),
            };
            StepCall { parsed, recorded }
        })
        .collect();
    distinct_ids(&calls)?;
    Ok(calls)
}

/// Whether a recorded legacy loader call still has the renamed loader offered.
///
/// Only the loader's historical name gets this bridge: a fresh call must
/// still name the exact tool the run offers.
fn legacy_loader_offered(tool: &str, offered: &[ToolSpec]) -> bool {
    tool == tools::LEGACY_LOAD_MCP_TOOLS
        && offered
            .iter()
            .any(|offered| tools::is_load_tools(&offered.name))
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
        Ok(tools::Call::Computer(neha::computer::Action::Screen { command })) => command.is_input(),
        Ok(tools::Call::Space(
            tools::SpaceCall::ScreenAct(_)
            | tools::SpaceCall::BrowserAct(_)
            | tools::SpaceCall::AppTypeSecret { .. },
        )) => true,
        Ok(tools::Call::Space(tools::SpaceCall::AppAct(batch))) => {
            batch.steps.iter().any(tools::AppStep::is_input)
        }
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
        Ok(tools::Call::Computer(neha::computer::Action::Screen { command })) => command.is_input(),
        Ok(tools::Call::Space(tools::SpaceCall::ScreenAct(batch))) => {
            batch.commands.iter().any(|command| command.is_input())
        }
        Ok(tools::Call::Space(tools::SpaceCall::BrowserAct(_))) => true,
        Ok(tools::Call::Space(tools::SpaceCall::AppTypeSecret { .. })) => true,
        Ok(tools::Call::Space(tools::SpaceCall::AppAct(batch))) => {
            batch.steps.iter().any(tools::AppStep::is_input)
        }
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

#[cfg(test)]
mod tests {
    use super::super::RecordedCall;
    use super::resumed_calls;
    use crate::model::ToolSpec;
    use crate::tools::{self, SpaceCall};

    fn loader(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_owned(),
            description: String::new(),
            parameters: serde_json::json!({"type": "object"}),
        }
    }

    fn recorded(tool: &str) -> RecordedCall {
        RecordedCall {
            call: "call-0".to_owned(),
            tool: tool.to_owned(),
            server: None,
            tool_name: None,
            arguments: serde_json::json!({"tools": ["space_info"]}),
            refused: None,
        }
    }

    #[test]
    fn a_recorded_legacy_loader_resumes_when_the_renamed_loader_is_offered() {
        let resumed = resumed_calls(
            vec![recorded(tools::LEGACY_LOAD_MCP_TOOLS)],
            &[loader(tools::LOAD_TOOLS)],
        )
        .expect("the legacy call resumes");
        assert!(
            matches!(
                resumed[0].parsed,
                Ok(tools::Call::Space(SpaceCall::LoadTools(_)))
            ),
            "the legacy name parses to the current loader call"
        );

        // A fresh call still has to name the offered tool exactly.
        let fresh = super::step_calls(
            0,
            &[crate::model::ToolCall {
                id: "call-0".to_owned(),
                name: tools::LEGACY_LOAD_MCP_TOOLS.to_owned(),
                arguments: r#"{"tools":["space_info"]}"#.to_owned(),
            }],
            &[loader(tools::LOAD_TOOLS)],
        )
        .expect("a step parses");
        assert!(
            fresh[0].parsed.is_err(),
            "a fresh legacy-named call is not offered"
        );

        // Neither name resumes when the run offers no loader at all.
        let absent = resumed_calls(vec![recorded(tools::LOAD_TOOLS)], &[]).expect("a step parses");
        assert!(absent[0].parsed.is_err(), "no loader is offered");
    }
}
