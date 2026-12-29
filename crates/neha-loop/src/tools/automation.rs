//! The Automation tools: the six operations a Run works Automation
//! with, their on-demand schemas, and the calls they parse into.

use neha::id::Id;
use serde::Deserialize;
use serde_json::json;

use crate::model::ToolSpec;

pub const AUTOMATION_CREATE: &str = "automation_create";
/// Lists Automations for this Bot.
pub const AUTOMATION_LIST: &str = "automation_list";
/// Changes an Automation.
pub const AUTOMATION_UPDATE: &str = "automation_update";
/// Pauses an Automation.
pub const AUTOMATION_PAUSE: &str = "automation_pause";
/// Deletes an Automation.
pub const AUTOMATION_DELETE: &str = "automation_delete";
/// Runs an Automation once now.
pub const AUTOMATION_RUN: &str = "automation_run";

/// The Automation tools, which the Space answers from its record.
pub const AUTOMATION_NAMES: [&str; 6] = [
    AUTOMATION_CREATE,
    AUTOMATION_LIST,
    AUTOMATION_UPDATE,
    AUTOMATION_PAUSE,
    AUTOMATION_DELETE,
    AUTOMATION_RUN,
];

/// Returns the Automation tool schemas.
///
/// A Run loads these on demand through `load_tools`: they are not part of
/// [`super::specs`], so an ordinary conversation never offers them up front.
#[must_use]
pub fn automation_specs() -> Vec<ToolSpec> {
    automation_specs_with(false)
}

/// Returns the Automation tool schemas for a Run whose Space has the
/// `webhook_triggers` Labs flag on.
///
/// The Webhook trigger branch is absent while the flag is off, so a Model
/// never sees a trigger the Space would refuse.
#[must_use]
pub fn automation_specs_with(webhook_triggers: bool) -> Vec<ToolSpec> {
    let work =
        json!({"type": "string", "format": "uuid", "description": "The Automation identifier."});
    let prompt = json!({
        "type": "string",
        "minLength": 1,
        "maxLength": 16384,
        "description": "Describe the recurring goal/intent (not frozen MCP tool arguments that may drift), and state when to reply `NO_REPLY` if nothing changed."
    });
    let when = automation_when_schema(webhook_triggers);
    let mut create_description = "Create an Automation for the acting User in this Conversation. Translate timing into the structured `when` trigger. Result has `message`; after saving, confirm the schedule to the User from `message`, keeping its date, time, weekday, and zone exact and never computing them yourself, then end this turn — do not test-run it or install dependencies unless explicitly asked to run now or check the environment. On `space_paused: true`, say it is saved but all Automations are paused until resumed.".to_owned();
    let mut update_description = "Change an Automation's name, trigger, prompt, or paused state. Only its creator or the Bot owner may. Call only when the User explicitly asks this turn to change an existing Automation. Result has `message`; confirm the change from it, keeping its date, time, weekday, and zone exact and never computing them yourself.".to_owned();
    if webhook_triggers {
        create_description.push_str(" A Webhook trigger starts the work only when an authenticated external request arrives. After saving one, tell the User to open Workspace → Automations and generate its access secret there; if `present_action` is available, offer it with target `{\"kind\":\"automations\"}`. Never ask for, accept, or return a secret in Chat.");
        update_description.push_str(" A Webhook trigger starts the work only when an authenticated external request arrives; its access secret is generated in Workspace → Automations and never in Chat.");
    }
    vec![
        ToolSpec {
            name: AUTOMATION_CREATE.to_owned(),
            description: create_description,
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "prompt": prompt.clone(),
                    "when": when.clone()
                },
                "required": ["name", "when", "prompt"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: AUTOMATION_LIST.to_owned(),
            description: "List the Automations you may manage for this Bot, with each item's next due time. When present, an item's `next_due_text` is the exact local date, time, weekday, and zone to quote when you mention its next run; never compute a weekday yourself. When `space_paused: true`, say all Automations are paused."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: AUTOMATION_UPDATE.to_owned(),
            description: update_description,
            parameters: json!({
                "type": "object",
                "properties": {
                    "work": work,
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "trigger": when,
                    "prompt": prompt,
                    "paused": {"type": "boolean"}
                },
                "required": ["work"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: AUTOMATION_PAUSE.to_owned(),
            description: "Pause an Automation without deleting it. Only its creator or the Bot owner may. Call only when the User explicitly asks this turn to stop an existing Automation. Result has `message`; use it when confirming the pause."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {"work": work}, "required": ["work"], "additionalProperties": false}),
        },
        ToolSpec {
            name: AUTOMATION_DELETE.to_owned(),
            description: "Delete an Automation. Only its creator or the Bot owner may. Call only when the User explicitly asks this turn to delete an existing Automation."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {"work": work}, "required": ["work"], "additionalProperties": false}),
        },
        ToolSpec {
            name: AUTOMATION_RUN.to_owned(),
            description: "Run an Automation once now under its usual no-overlap and rate limits. A Watcher still checks first and only works when its output changes."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {"work": work}, "required": ["work"], "additionalProperties": false}),
        },
    ]
}

/// The structured schedule or Watcher trigger shared by Automation create
/// and update. A `workdays` schedule names a holiday calendar and a local
/// wall-clock time, so a Bot can schedule statutory workdays without listing
/// every adjusted weekend itself.
fn automation_when_schema(webhook_triggers: bool) -> serde_json::Value {
    let mut branches = vec![
        json!({
            "type": "object",
            "properties": {
                "kind": {"const": "schedule"},
                "at": {"type": "string", "format": "date-time"},
                "every_seconds": {"type": "integer", "minimum": 300},
                "daily": {"type": "object", "properties": {"time": {"type": "string", "pattern": "^(?:[01][0-9]|2[0-3]):[0-5][0-9]$"}}, "required": ["time"], "additionalProperties": false},
                "weekly": {"type": "object", "properties": {"weekdays": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"enum": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]}}, "time": {"type": "string", "pattern": "^(?:[01][0-9]|2[0-3]):[0-5][0-9]$"}}, "required": ["weekdays", "time"], "additionalProperties": false},
                "monthly": {"type": "object", "properties": {"day": {"type": "integer", "minimum": 1, "maximum": 31}, "time": {"type": "string", "pattern": "^(?:[01][0-9]|2[0-3]):[0-5][0-9]$"}}, "required": ["day", "time"], "additionalProperties": false},
                "workdays": {
                    "type": "object",
                    "description": "A local time on the statutory workdays of a calendar, including its adjusted weekend workdays.",
                    "properties": {
                        "calendar": {"const": "CN", "description": "CN is China's statutory workday calendar."},
                        "time": {"type": "string", "pattern": "^(?:[01][0-9]|2[0-3]):[0-5][0-9]$", "description": "Local time in the saved time zone."}
                    },
                    "required": ["calendar", "time"],
                    "additionalProperties": false
                }
            },
            "required": ["kind"],
            "additionalProperties": false
        }),
        json!({
            "type": "object",
            "properties": {
                "kind": {"const": "watch"},
                "command": {"type": "string", "minLength": 1, "maxLength": 16384},
                "every_seconds": {"type": "integer", "minimum": 300, "description": "Defaults to 900 seconds."}
            },
            "required": ["kind", "command"],
            "additionalProperties": false
        }),
    ];
    if webhook_triggers {
        branches.push(json!({
            "type": "object",
            "description": "Starts only when an authenticated external HTTP request arrives (or the local CLI fires it).",
            "properties": {
                "kind": {"const": "webhook"},
                "auth_mode": {
                    "enum": ["bearer", "standard_webhooks"],
                    "description": "How external callers authenticate. Defaults to bearer; standard_webhooks uses HMAC-SHA256."
                }
            },
            "required": ["kind"],
            "additionalProperties": false
        }));
    }
    json!({
        "description": "A structured schedule or Watcher trigger. For statutory workdays, such as China's adjusted working days, use `workdays` with calendar CN and a local HH:MM time.",
        "oneOf": branches
    })
}

/// What one Automation tool call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationCall {
    /// Creates Automation for the acting User.
    Create {
        /// Its short display name.
        name: String,
        /// The structured schedule or Watcher.
        when: neha::record::AutomationTrigger,
        /// The instruction a normal run receives.
        prompt: String,
    },
    /// Lists the Automation this caller may manage.
    List,
    /// Changes an Automation.
    Update(neha::record::AutomationUpdate),
    /// Pauses an Automation.
    Pause {
        /// The Automation.
        work: Id,
    },
    /// Removes an Automation.
    Remove {
        /// The Automation.
        work: Id,
    },
    /// Runs one occurrence now.
    Run {
        /// The Automation.
        work: Id,
    },
}

/// Parses the arguments of an `automation_create` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AutomationCreateArguments {
    pub(super) name: String,
    pub(super) when: neha::record::AutomationTrigger,
    pub(super) prompt: String,
}

/// Parses the arguments of an Automation call that names one item.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AutomationArguments {
    pub(super) work: Id,
}
