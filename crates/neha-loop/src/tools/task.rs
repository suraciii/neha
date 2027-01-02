//! The Board Task tools: the five operations a Run works its Tasks
//! with, their strict schemas, and the calls they parse into.

use neha::id::Id;
use neha::record::{
    MAX_TASK_REASON_CHARS, MAX_TASK_TITLE_CHARS, TaskState, validate_task_reason,
    validate_task_title,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::model::ToolSpec;
use neha::tool::TASK_LIST;

pub const TASK_CREATE: &str = "task_create";
/// The Board tool that attaches a Task in place to the current Group Thread.
pub const TASK_ATTACH: &str = "task_attach";
/// The Board tool that updates a Task's state, title, or assignee.
pub const TASK_SET_STATE: &str = "task_set_state";
/// The Board tool that explicitly marks a Task completed.
pub const TASK_COMPLETE: &str = "task_complete";
/// The Board tool that creates several dependent Tasks at once.
pub const TASK_PLAN: &str = "task_plan";
/// The Board tool that returns its Task to ready.
pub const TASK_RELEASE: &str = "task_release";
/// The Board tool that marks its Task failed.
pub const TASK_FAIL: &str = "task_fail";

/// The most Tasks one `task_plan` call creates.
pub const MAX_TASK_PLAN_TASKS: usize = 50;

/// The default number of Tasks one `task_list` call returns.
pub(super) const DEFAULT_TASK_LIST_LIMIT: u32 = 20;

/// The most Tasks one `task_list` call returns.
pub(super) const MAX_TASK_LIST_LIMIT: u32 = 50;

/// The longest completion window one `task_list` call accepts, in hours.
pub(super) const MAX_TASK_LIST_COMPLETED_SINCE_HOURS: u32 = 720;

/// The most lifecycle states one `task_list` call filters by.
pub(super) const MAX_TASK_LIST_STATES: usize = 10;

/// Every Task lifecycle state in wire order, for the `task_list` schema.
const TASK_STATE_NAMES: [&str; MAX_TASK_LIST_STATES] = [
    "draft",
    "waiting",
    "ready",
    "claimed",
    "in_progress",
    "blocked",
    "paused",
    "completed",
    "failed",
    "canceled",
];

/// The optional `assignee` property of the Task tools.
fn task_assignee_schema() -> serde_json::Value {
    json!({
        "type": "string",
        "description": "The id of a Bot in this Group or Board that works the Task; it may be you. A refusal lists the Bots you can name."
    })
}

/// The optional `title` property of the Task tools.
pub(super) fn task_title_schema() -> serde_json::Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": MAX_TASK_TITLE_CHARS,
        "description": "Short outcome-based Task title (1-120 chars, 2-8 words; summarize the goal instead of copying a raw chat line or bare @mention)."
    })
}

/// The optional `state` property (`draft` or `ready`) of the Task tools.
pub(super) fn task_backlog_state_schema() -> serde_json::Value {
    json!({
        "type": "string",
        "enum": ["draft", "ready"],
        "description": "Use \"draft\" while shaping/aligning in Backlog (never auto-claimed or auto-completed); use \"ready\" to release for autonomous execution."
    })
}

/// The optional `state` property (`in_progress`, `draft`, or `ready`) of `task_attach`.
pub(super) fn task_attach_state_schema() -> serde_json::Value {
    json!({
        "type": "string",
        "enum": ["in_progress", "draft", "ready"],
        "description": "Defaults to \"in_progress\" when you are already working on this Thread; use \"draft\" only to park for later, or \"ready\" to hand off to another Bot or wait on needs."
    })
}

/// The optional `state` property of `task_set_state`.
pub(super) fn task_set_state_schema() -> serde_json::Value {
    json!({
        "type": "string",
        "enum": ["draft", "ready", "in_progress", "blocked"],
        "description": "Use \"draft\" to park in Backlog, \"in_progress\" when actively working (or reopening), \"ready\" to queue for autonomous claim, or \"blocked\" with a reason when waiting on a person's decision."
    })
}

/// The optional `reason` property of `task_set_state`, `task_complete`, and `task_fail`.
fn task_reason_schema() -> serde_json::Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": MAX_TASK_REASON_CHARS,
        "description": "One-line reason or completion summary (1-160 chars, no control characters)."
    })
}

/// Validates and trims an optional Task reason or completion summary.
pub(super) fn normalize_task_reason(raw: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim().to_owned();
    validate_task_reason(Some(&trimmed)).map_err(|error| error.to_string())?;
    Ok(Some(trimmed))
}

/// Ensures an explicit target state is one of the settable states.
pub(super) fn check_settable_state(state: TaskState) -> Result<TaskState, String> {
    match state {
        TaskState::Draft | TaskState::Ready | TaskState::InProgress | TaskState::Blocked => {
            Ok(state)
        }
        _ => Err("state must be \"draft\", \"ready\", \"in_progress\", or \"blocked\"".to_owned()),
    }
}

/// Validates and trims an optional Task title.
pub(super) fn normalize_task_title(raw: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim().to_owned();
    validate_task_title(Some(&trimmed), false).map_err(|error| error.to_string())?;
    Ok(Some(trimmed))
}

/// Ensures an explicit initial/target state is `draft` or `ready`.
pub(super) fn check_draft_or_ready(state: TaskState) -> Result<TaskState, String> {
    match state {
        TaskState::Draft | TaskState::Ready => Ok(state),
        _ => Err("state must be \"draft\" or \"ready\"".to_owned()),
    }
}

/// Ensures an explicit `task_attach` initial state is `in_progress`, `draft`, or `ready`.
pub(super) fn check_attach_state(state: TaskState) -> Result<TaskState, String> {
    match state {
        TaskState::InProgress | TaskState::Draft | TaskState::Ready => Ok(state),
        _ => Err("state must be \"in_progress\", \"draft\", or \"ready\"".to_owned()),
    }
}

/// Schema of `task_attach`.
#[must_use]
pub fn task_attach_spec() -> ToolSpec {
    ToolSpec {
        name: TASK_ATTACH.to_owned(),
        description: "Track the current Group Thread in place as a Task (keeps replies and \
                      files). Defaults to state=\"in_progress\" while working; pass \
                      state=\"draft\" to park, or state=\"ready\" to hand off or wait on needs. \
                      In a 1:1 Chat pass `group` and `thread`."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "group": {
                    "type": "string",
                    "format": "uuid",
                    "description": "Target Group or Board in a 1:1 Chat; omit in a Group or Board."
                },
                "thread": {
                    "type": "string",
                    "format": "uuid",
                    "description": "Untracked Thread root in that target Group or Board, in a 1:1 Chat."
                },
                "title": task_title_schema(),
                "state": task_attach_state_schema(),
                "tags": {"type": "array", "items": {"type": "string"}},
                "needs": {"type": "array", "items": {"type": "string"}},
                "assignee": task_assignee_schema()
            },
            "additionalProperties": false
        }),
    }
}

/// Schema of `task_set_state`.
#[must_use]
pub fn task_set_state_spec() -> ToolSpec {
    ToolSpec {
        name: TASK_SET_STATE.to_owned(),
        description: "Update a Task's state (\"draft\", \"in_progress\", \"ready\", or \
                      \"blocked\" with reason) and/or refine its title or assignee. Omit state \
                      to update metadata without changing state or interrupting a claimed Run. \
                      In a 1:1 Chat pass `group`."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "group": {
                    "type": "string",
                    "format": "uuid",
                    "description": "Target Group or Board in a 1:1 Chat; omit in a Group or Board."
                },
                "task": {"type": "string"},
                "state": task_set_state_schema(),
                "title": task_title_schema(),
                "assignee": task_assignee_schema(),
                "reason": task_reason_schema()
            },
            "required": ["task"],
            "additionalProperties": false
        }),
    }
}
/// Returns the Board Task tool schemas.
pub(super) fn task_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: TASK_CREATE.to_owned(),
            description: "Create a Task in the current Group or Board. Set state=\"draft\" to \
                          shape in Backlog without auto-claiming (optional start_run=true), or \
                          \"ready\" (default) to delegate. Name assignee in a Group; use \
                          task_plan for dependent Tasks."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": task_title_schema(),
                    "text": {"type": "string"},
                    "state": task_backlog_state_schema(),
                    "start_run": {
                        "type": "boolean",
                        "description": "When state=\"draft\" and an assignee is set, queue an immediate alignment Run on the new Thread without claiming."
                    },
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "needs": {"type": "array", "items": {"type": "string"}},
                    "assignee": task_assignee_schema()
                },
                "required": ["text"],
                "additionalProperties": false
            }),
        },
        task_attach_spec(),
        task_set_state_spec(),
        ToolSpec {
            name: TASK_COMPLETE.to_owned(),
            description: "Explicitly mark a Task completed once its deliverables are verified. \
                          Rejected while any Subagent, undelivered result, unanswered wait, or \
                          running notify_on_exit background process remains. Ending a Run does \
                          NOT complete a Task."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "task": {"type": "string"},
                    "summary": task_reason_schema()
                },
                "required": ["task"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: TASK_PLAN.to_owned(),
            description: format!(
                "Create 1 to {MAX_TASK_PLAN_TASKS} dependent Tasks in the current Group or Board \
                 in one step. Tasks with met needs start ready (or draft if set); others wait."
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "plan_title": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": neha::record::MAX_TASK_LIST_TITLE_CHARS,
                        "description": "Optional short heading for the automatic Task Status Card when the plan creates 2+ Tasks."
                    },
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
                                "title": task_title_schema(),
                                "text": {"type": "string"},
                                "state": task_backlog_state_schema(),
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
            description: "List Tasks in the current Group/Board; in a 1:1 Chat omit `group` \
                          for all non-archived Groups/Boards the User and Bot both read. Filters \
                          narrow rows; `counts_by_state` summarizes boards/daily reports \
                          (`needs_you`: the User's own waits and summons). Truncation keeps the \
                          newest Tasks."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "group": {
                        "type": "string",
                        "format": "uuid",
                        "description": "Target Group or Board in a 1:1 Chat; omit in a Group or Board. In a 1:1 Chat omitting it queries every non-archived Group/Board the User and Bot both read."
                    },
                    "activity": {
                        "type": "string",
                        "enum": ["waiting", "running", "failed", "idle"],
                        "description": "Only Tasks whose live execution state matches."
                    },
                    "mine_only": {
                        "type": "boolean",
                        "description": "Only Tasks claimed by or assigned to this Bot."
                    },
                    "states": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_TASK_LIST_STATES,
                        "uniqueItems": true,
                        "items": {"type": "string", "enum": TASK_STATE_NAMES},
                        "description": "Only Tasks whose lifecycle state is in this set."
                    },
                    "completed_since_hours": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_TASK_LIST_COMPLETED_SINCE_HOURS,
                        "description": "Only completed Tasks whose terminal state is newer than this many hours."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_TASK_LIST_LIMIT,
                        "default": DEFAULT_TASK_LIST_LIMIT,
                        "description": "Maximum Tasks to return (default 20); when more match, the newest are kept."
                    }
                },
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
            description: "Mark the Task failed, with an optional reason. A bound Run marks \
                          the Task it owns; in an in_progress Task with no active Run, its \
                          assignee Bot may report failure directly."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "task": {"type": "string"},
                    "reason": task_reason_schema()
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
        /// Optional concise readable title.
        title: Option<String>,
        /// The Task's first Message.
        text: String,
        /// Initial state (`draft` or `ready`), defaulting to `ready`.
        state: Option<TaskState>,
        /// Whether to queue an immediate alignment Run when `state == Draft`.
        start_run: bool,
        /// Its labels.
        tags: Vec<String>,
        /// Tasks that must complete first.
        needs: Vec<Id>,
        /// The Bot that works it, when the call names one.
        assignee: Option<Id>,
    },
    /// Attaches a Task in place to the current Group Thread.
    Attach {
        /// A Group or Board to attach in from a 1:1 Chat, when the call names one.
        group: Option<Id>,
        /// The untracked Thread root to attach in a 1:1 Chat, when the call names one.
        thread: Option<Id>,
        /// Optional concise readable title.
        title: Option<String>,
        /// Initial state (`in_progress`, `draft`, or `ready`), defaulting to `in_progress`.
        state: Option<TaskState>,
        /// Its labels.
        tags: Vec<String>,
        /// Tasks that must complete first.
        needs: Vec<Id>,
        /// The Bot that works it, defaulting to the calling Bot.
        assignee: Option<Id>,
    },
    /// Moves a Task among the settable states and/or refines its title or assignee.
    SetState {
        /// A Group or Board holding the Task from a 1:1 Chat, when the call names one.
        group: Option<Id>,
        /// The Task to update.
        task: Id,
        /// Optional target state (`draft`, `ready`, `in_progress`, or `blocked`).
        state: Option<TaskState>,
        /// Optional updated title.
        title: Option<String>,
        /// Optional Bot assignee to set before changing state.
        assignee: Option<Id>,
        /// Why the Task enters `blocked`.
        reason: Option<String>,
    },
    /// Explicitly completes a Task.
    Complete {
        /// The Task to complete.
        task: Id,
        /// Optional short completion summary.
        summary: Option<String>,
    },
    /// Creates several dependent Tasks in the current Group or Board at once.
    Plan {
        /// The Model's identifier for this call, which keys its one write.
        ///
        /// Parsing leaves it empty; the loop binds it with
        /// [`super::Call::bind_call_id`] before the Space serves the call.
        call: String,
        /// An optional heading for the automatic Task Status Card.
        title: Option<String>,
        /// The Tasks, in the order the Model wrote them.
        tasks: Vec<PlannedTask>,
    },
    /// Lists the current Group's Tasks, or another readable container's from a 1:1 Chat.
    List {
        /// A Group or Board to list from a 1:1 Chat, when the call names one.
        group: Option<Id>,
        /// Only Tasks whose live execution state matches, when named.
        activity: Option<String>,
        /// Only Tasks claimed by or assigned to this Bot.
        mine_only: bool,
        /// Only Tasks in these lifecycle states; empty means every state.
        states: Vec<TaskState>,
        /// Only completed Tasks changed within this many hours, when named.
        completed_since_hours: Option<u32>,
        /// The most Tasks to return (1..=50, default 20).
        limit: u32,
    },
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
    #[serde(default)]
    pub(super) title: Option<String>,
    pub(super) text: String,
    #[serde(default)]
    pub(super) state: Option<TaskState>,
    #[serde(default)]
    pub(super) start_run: bool,
    #[serde(default)]
    pub(super) tags: Vec<String>,
    #[serde(default)]
    pub(super) needs: Vec<Id>,
    #[serde(default)]
    pub(super) assignee: Option<Id>,
}

/// Parses the arguments of a `task_attach` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskAttachArguments {
    #[serde(default)]
    pub(super) group: Option<Id>,
    #[serde(default)]
    pub(super) thread: Option<Id>,
    #[serde(default)]
    pub(super) title: Option<String>,
    #[serde(default)]
    pub(super) state: Option<TaskState>,
    #[serde(default)]
    pub(super) tags: Vec<String>,
    #[serde(default)]
    pub(super) needs: Vec<Id>,
    #[serde(default)]
    pub(super) assignee: Option<Id>,
}

/// Parses the arguments of a `task_set_state` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskSetStateArguments {
    #[serde(default)]
    pub(super) group: Option<Id>,
    pub(super) task: Id,
    #[serde(default)]
    pub(super) state: Option<TaskState>,
    #[serde(default)]
    pub(super) title: Option<String>,
    #[serde(default)]
    pub(super) assignee: Option<Id>,
    #[serde(default)]
    pub(super) reason: Option<String>,
}

/// Parses the arguments of a `task_complete` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskCompleteArguments {
    pub(super) task: Id,
    #[serde(default)]
    pub(super) summary: Option<String>,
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
    /// Optional concise readable title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The Task's first Message.
    pub text: String,
    /// Optional initial state (`draft` or `ready`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TaskState>,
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
    #[serde(default)]
    pub(super) plan_title: Option<String>,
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

/// Parses the arguments of a `task_list` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskListArguments {
    #[serde(default)]
    pub(super) group: Option<Id>,
    #[serde(default)]
    pub(super) activity: Option<String>,
    #[serde(default)]
    pub(super) mine_only: bool,
    #[serde(default)]
    pub(super) states: Option<Vec<TaskState>>,
    #[serde(default)]
    pub(super) completed_since_hours: Option<u32>,
    #[serde(default)]
    pub(super) limit: Option<u32>,
}
