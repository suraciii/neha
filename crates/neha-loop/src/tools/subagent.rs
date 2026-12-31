//! The Subagent tools a parent Run manages its Subagents with.

use neha::id::Id;
use serde::Deserialize;
use serde_json::json;

use crate::model::ToolSpec;
use neha::tool::{SUBAGENT_LIST, SUBAGENT_SEND, SUBAGENT_SPAWN, SUBAGENT_STOP};

/// The largest title a Subagent may have.
pub const MAX_SUBAGENT_TITLE_BYTES: usize = 120;

/// The largest first request a Subagent may start with.
pub const MAX_SUBAGENT_PROMPT_BYTES: usize = 32 * 1024;

/// Returns the tools a parent Run uses to manage its Subagents.
///
/// A Subagent Run never offers these: its work is delegated, and it has no
/// Conversation of its own to manage.
#[must_use]
pub fn subagent_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: SUBAGENT_SPAWN.to_owned(),
            description: "Start a background Subagent on long/parallel work (reports to you, \
                          never the User). Pass exact goals, draft paths, and workspace outputs. \
                          For one long external coding agent (dsh/agy/claude/codex), prefer \
                          process_start(background: true) in the main conversation; use a \
                          Subagent for parallel tracks, isolated research, or mid-chat yielding. \
                          On an unrelated short question mid-run in a 1:1 Chat (not SSH, Screen, \
                          or nearly done), delegate remaining heavy work and answer directly."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_SUBAGENT_TITLE_BYTES,
                        "description": "A short title the User sees."
                    },
                    "prompt": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_SUBAGENT_PROMPT_BYTES,
                        "description": "The delegated work, including the result to report and where to write files."
                    }
                },
                "required": ["title", "prompt"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SUBAGENT_LIST.to_owned(),
            description: "List this Conversation's Subagents, or read one in detail when you \
                          name it. Use it to check progress or recover a full result."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "subagent": {
                        "type": "string",
                        "description": "One Subagent to read."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SUBAGENT_STOP.to_owned(),
            description:
                "Stop one Subagent. Its current Run ends; nothing else in the Conversation stops."
                    .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "subagent": {
                        "type": "string",
                        "description": "The Subagent to stop."
                    }
                },
                "required": ["subagent"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SUBAGENT_SEND.to_owned(),
            description: "Give an existing Subagent a follow-up request. It joins the \
                          Subagent's next turn; a working Subagent finishes its current \
                          Run first. The Subagent reads its earlier answers and reports back \
                          to you, never to the User."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "subagent": {
                        "type": "string",
                        "description": "The Subagent to continue."
                    },
                    "message": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_SUBAGENT_PROMPT_BYTES,
                        "description": "The follow-up work or question."
                    }
                },
                "required": ["subagent", "message"],
                "additionalProperties": false
            }),
        },
    ]
}

/// What one Subagent tool call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubagentCall {
    /// Spawn a background Subagent with its first request.
    Spawn {
        /// The title the parent gives it.
        title: String,
        /// The work it starts with.
        prompt: String,
    },
    /// List the Conversation's Subagents, or read one in detail.
    List {
        /// One Subagent to read, when the call names it.
        subagent: Option<Id>,
    },
    /// Stop one Subagent.
    Stop {
        /// The Subagent to stop.
        subagent: Id,
    },
    /// Give one Subagent a follow-up request.
    Send {
        /// The Subagent to continue.
        subagent: Id,
        /// The follow-up work.
        message: String,
    },
}

/// Parses the arguments of a `subagent_spawn` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubagentSpawnArguments {
    pub(super) title: String,
    pub(super) prompt: String,
}

/// Parses the arguments of a `subagent_list` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubagentListArguments {
    #[serde(default)]
    pub(super) subagent: Option<Id>,
}

/// Parses the arguments of a `subagent_stop` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubagentStopArguments {
    pub(super) subagent: Id,
}

/// Parses the arguments of a `subagent_send` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubagentSendArguments {
    pub(super) subagent: Id,
    pub(super) message: String,
}
