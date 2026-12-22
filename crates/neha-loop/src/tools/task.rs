//! The Board Task tools: the five operations a Run works its Tasks
//! with, their strict schemas, and the calls they parse into.

use neha::id::Id;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::model::ToolSpec;
use neha::tool::TASK_LIST;

pub const TASK_CREATE: &str = "task_create";
/// The Board tool that creates several dependent Tasks at once.
pub const TASK_PLAN: &str = "task_plan";
/// The Board tool that returns its Task to ready.
pub const TASK_RELEASE: &str = "task_release";
/// The Board tool that marks its Task failed.
pub const TASK_FAIL: &str = "task_fail";

/// The most Tasks one `task_plan` call creates.
pub const MAX_TASK_PLAN_TASKS: usize = 50;

/// The optional `assignee` property of the Task tools.
fn task_assignee_schema() -> serde_json::Value {
    json!({
        "type": "string",
        "description": "The id of a Bot in this Group or Board that works the Task; it may be you. A refusal lists the Bots you can name."
    })
}

/// Returns the Board Task tool schemas.
pub(super) fn task_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: TASK_CREATE.to_owned(),
            description: "Create a Task in the current Group or Board. Its Thread is the work \
                          log. In a Group, name the Bot that works it as assignee. On a Board, \
                          leave assignee out to let the Board's claimants pick it up. To create \
                          several dependent Tasks, use task_plan."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "text": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "needs": {"type": "array", "items": {"type": "string"}},
                    "assignee": task_assignee_schema()
                },
                "required": ["text"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: TASK_PLAN.to_owned(),
            description: format!(
                "Create 1 to {MAX_TASK_PLAN_TASKS} Tasks with their dependencies in the \
                 current Group or Board in one step: either every Task is created or none is. \
                 A Task whose needs are all complete starts ready; the others wait. Each Task \
                 follows the task_create rules for assignee."
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "tasks": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_TASK_PLAN_TASKS,
                        "items": {
                            "type": "object",
                            "properties": {
                                "key": {
                                    "type": "string",
                                    "description": "A short name other Tasks in this plan use in needs."
                                },
                                "text": {"type": "string"},
                                "tags": {"type": "array", "items": {"type": "string"}},
                                "needs": {
                                    "type": "array",
                                    "items": {"type": "string"},
                                    "description": "Keys of Tasks in this plan, before or after this one, or ids of Tasks already here."
                                },
                                "assignee": task_assignee_schema()
                            },
                            "required": ["text"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["tasks"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: TASK_LIST.to_owned(),
            description: "List the Tasks in the current Group that the User may read.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: TASK_RELEASE.to_owned(),
            description: "Return the Task this Run owns to ready so another Bot may claim it."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {"task": {"type": "string"}},
                "required": ["task"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: TASK_FAIL.to_owned(),
            description: "Mark the Task this Run owns failed, with an optional reason.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "task": {"type": "string"},
                    "reason": {"type": "string"}
                },
                "required": ["task"],
                "additionalProperties": false
            }),
        },
    ]
}

/// One Board tool operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskCall {
    /// Creates a Task in the current Group or Board.
    Create {
        /// The Task's first Message.
        text: String,
        /// Its labels.
        tags: Vec<String>,
        /// Tasks that must complete first.
        needs: Vec<Id>,
        /// The Bot that works it, when the call names one.
        assignee: Option<Id>,
    },
    /// Creates several dependent Tasks in the current Group or Board at once.
    Plan {
        /// The Model's identifier for this call, which keys its one write.
        ///
        /// Parsing leaves it empty; the loop binds it with
        /// [`super::Call::bind_call_id`] before the Space serves the call.
        call: String,
        /// The Tasks, in the order the Model wrote them.
        tasks: Vec<PlannedTask>,
    },
    /// Lists the current Group's Tasks.
    List,
    /// Returns this Run's Task to ready.
    Release {
        /// The Task.
        task: Id,
    },
    /// Marks this Run's Task failed.
    Fail {
        /// The Task.
        task: Id,
        /// Why it failed.
        reason: Option<String>,
    },
}

/// Parses the arguments of a `task_create` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskCreateArguments {
    pub(super) text: String,
    #[serde(default)]
    pub(super) tags: Vec<String>,
    #[serde(default)]
    pub(super) needs: Vec<Id>,
    #[serde(default)]
    pub(super) assignee: Option<Id>,
}

/// One Task of a `task_plan` call, as the Model wrote it.
///
/// A field the schema does not name refuses the whole plan before the Space
/// sees any of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedTask {
    /// The name other Tasks of the same plan use to need this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The Task's first Message.
    pub text: String,
    /// Its labels.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Plan keys or existing Task ids that must complete first.
    #[serde(default)]
    pub needs: Vec<String>,
    /// The Bot that works it, when the plan names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<Id>,
}

/// Parses the arguments of a `task_plan` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskPlanArguments {
    pub(super) tasks: Vec<PlannedTask>,
}

/// Parses the arguments of a `task_release` or `task_fail` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskArguments {
    pub(super) task: Id,
    #[serde(default)]
    pub(super) reason: Option<String>,
}
