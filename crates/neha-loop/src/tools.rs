//! The built-in tools and their schemas.
//!
//! A Bot's tools are its Computer tools (`shell`, `read_file`, `write_file`,
//! and `list_files`), the screen tools of a Bot that may work its screen, the
//! tools the Space serves itself (`skill` and `run_skill_script`), its record
//! tools (`remember`, `forget`, `list_memories`, and `plan`), and its Vault
//! tools (`request_credential` and `list_credentials`).
//! A Computer tool becomes an Action the loop asks the Space about; a Space
//! tool is a call the Space answers under the approvals the action names; a
//! record tool is an operation the loop runs directly against the record; a
//! Vault tool is a call the Space answers from its Vault, waiting for the User
//! when a credential is new.

use std::collections::BTreeMap;

use neha::computer::{
    Action, DEFAULT_TIMEOUT, MAX_COMMAND_BYTES, MAX_WAIT, MAX_WRITE_BYTES, Pointer, ScreenCommand,
    ScrollDirection,
};
use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope};
use neha::record::{
    ActionCardInput, MAX_GROUP_CANVAS_BYTES, PlanEntry, PlanState, QuestionInput, ViewCardInput,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::vault::{VaultKind, VaultSchema, VaultTemplate, VaultVariable};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::model::ToolSpec;

mod bot_template;
mod browser;
mod present_action;
mod present_card;
mod space_management;

pub use bot_template::{
    BOT_TEMPLATE_INSPECT, BOT_TEMPLATE_STAGE, BotTemplateToolCall, bot_template_inspect_spec,
    bot_template_specs, bot_template_stage_spec, parse_bot_template_tool,
};
pub use browser::MAX_BROWSER_ACTIONS;
pub use present_action::{PRESENT_ACTION, present_action_spec};
pub use present_card::{PRESENT_CARD, present_card_spec};
pub use space_management::{
    AddComputerArguments, AddSshComputerArguments, BoardCanvasMode, BoardCanvasWriteArguments,
    BoardTaskArguments, ComputerGrantArguments, CreateBoardArguments, CreateInviteArguments,
    MoveBotArguments, ReadBoardArguments, ReadContextArguments, RouteToBoardArguments,
    SPACE_ADD_COMPUTER, SPACE_ADD_GROUP_MEMBER, SPACE_ADD_SSH_COMPUTER, SPACE_ATTENTION_SUMMARY,
    SPACE_CREATE_BOARD, SPACE_CREATE_BOT, SPACE_CREATE_GROUP, SPACE_CREATE_INVITE,
    SPACE_DELETE_BOARD, SPACE_DELETE_BOT, SPACE_GRANT_COMPUTER, SPACE_INFO, SPACE_LIST_BOARDS,
    SPACE_LIST_BOTS, SPACE_LIST_CAPABILITIES, SPACE_LIST_COMPUTERS, SPACE_LIST_GROUPS,
    SPACE_LIST_MEMBERS, SPACE_MANAGEMENT_NAMES, SPACE_MOVE_BOT, SPACE_READ_BOARD,
    SPACE_READ_CONTEXT, SPACE_REMOVE_GROUP_MEMBER, SPACE_REVOKE_GROUP_GRANT, SPACE_ROUTE_TO_BOARD,
    SPACE_SET_GROUP_GRANT, SPACE_SUBSCRIBE_GROUP_BOT, SPACE_UNGRANT_COMPUTER, SPACE_UPDATE_BOARD,
    SPACE_UPDATE_BOT, SPACE_UPDATE_GROUP, SpaceManagementApproval, SpaceManagementCall,
    SpaceManagementRisk, UpdateBoardArguments, UpdateGroupArguments, is_space_management,
    is_space_management_read, normalize_capability_names, space_management_always_asks,
    space_management_call, space_management_lasting_scope, space_management_risk,
    space_management_rule_may_cover, space_management_specs, space_management_tool_always_asks,
    space_management_tool_never_covered,
};

pub use neha::tool::{
    APP_ACT, APP_OBSERVE, APP_TYPE_SECRET, APP_WINDOWS, ASK_USER, BROWSER_ACT, BROWSER_NAMES,
    BROWSER_NAVIGATE, BROWSER_SNAPSHOT, CANVAS_READ, DELETE_CREDENTIAL, FORGET, GROUP_READ,
    GROUP_SEARCH, LIBRARY_SEARCH, LIST_CREDENTIALS, LIST_FILES, LIST_MEMORIES, LOAD_TOOLS, PLAN,
    PROCESS_LIST, PROCESS_READ, PROCESS_START, PROCESS_STOP, PROCESS_WRITE, READ_FILE,
    READ_HISTORY, REMEMBER, REQUEST_CREDENTIAL, REQUEST_TAKEOVER, RUN_SKILL_SCRIPT, SCREEN_ACT,
    SCREEN_NAMES, SCREENSHOT, SEARCH_HISTORY, SHELL, SKILL, SUBAGENT_LIST, SUBAGENT_NAMES,
    SUBAGENT_SEND, SUBAGENT_SPAWN, SUBAGENT_STOP, TASK_LIST, WRITE_FILE, clears_observation,
    is_browser, is_screen, is_subagent, observes_screen, observes_screen_result,
};

/// The largest path a file tool accepts.
const MAX_PATH_BYTES: usize = 4 * 1024;

/// The longest a `wait` tool call may wait.
const MAX_WAIT_MS: u64 = MAX_WAIT.as_millis() as u64;

pub use neha::computer::MAX_TYPE_CHARS;

/// The most actions one `screen_act` call runs.
const MAX_SCREEN_ACTIONS: usize = 24;

/// The most wheel steps one `screen_act` scroll action makes.
///
/// Matches the driver's own cap, so the bound the Model reads is the bound
/// the Computer applies.
const MAX_SCROLL_AMOUNT: u32 = 10;

/// The largest title a Subagent may have.
pub const MAX_SUBAGENT_TITLE_BYTES: usize = 120;

/// The largest first request a Subagent may start with.
pub const MAX_SUBAGENT_PROMPT_BYTES: usize = 32 * 1024;

/// The longest a `key` tool call's chord may be, in bytes.
const MAX_KEY_CHARS: usize = 64;

/// The longest intent summary a broad built-in tool accepts, in characters.
pub const MAX_SUMMARY_CHARS: usize = 80;

/// Every managed process tool, in the order they are offered.
pub const PROCESS_NAMES: &[&str] = &[
    PROCESS_START,
    PROCESS_READ,
    PROCESS_WRITE,
    PROCESS_STOP,
    PROCESS_LIST,
];
/// The longest one managed session start may wait for initial output, in milliseconds.
pub const MAX_PROCESS_START_WAIT_MS: u64 = 30_000;
/// The longest one managed session read may wait, in milliseconds.
pub const MAX_PROCESS_WAIT_MS: u64 = 300_000;
/// The most text one managed session write may deliver.
pub const MAX_PROCESS_INPUT_BYTES: usize = 16 * 1024;
/// The longest session id a managed process tool accepts.
pub const MAX_PROCESS_SESSION_BYTES: usize = 128;
/// The longest label a background process may carry, in characters.
pub const MAX_PROCESS_LABEL_CHARS: usize = 64;
/// The shortest silence a one-shot watch may wait for, in seconds.
pub const MIN_PROCESS_WATCH_IDLE_SECS: u32 = 5;
/// The longest silence a one-shot watch may wait for, in seconds.
pub const MAX_PROCESS_WATCH_IDLE_SECS: u32 = 300;
/// The shortest upper bound one-shot watch may carry, in seconds.
pub const MIN_PROCESS_WATCH_MAX_SECS: u32 = 10;
/// The longest upper bound one-shot watch may carry, in seconds.
pub const MAX_PROCESS_WATCH_MAX_SECS: u32 = 1_800;
/// The default upper bound of a one-shot watch, in seconds.
pub const DEFAULT_PROCESS_WATCH_MAX_SECS: u32 = 600;
/// The tool that hands work to another Bot in the same Thread.
pub const HANDOFF_TO_BOT: &str = "handoff_to_bot";
/// The Board tool that creates a Task.
pub const TASK_CREATE: &str = "task_create";
/// The Board tool that creates several dependent Tasks at once.
pub const TASK_PLAN: &str = "task_plan";
/// The Board tool that returns its Task to ready.
pub const TASK_RELEASE: &str = "task_release";
/// The Board tool that marks its Task failed.
pub const TASK_FAIL: &str = "task_fail";
/// Both Group Record tools, in the order they are offered.
pub const GROUP_NAMES: [&str; 2] = [GROUP_READ, GROUP_SEARCH];
/// The Record tool that edits a Group's shared Markdown Canvas.
pub const CANVAS_EDIT: &str = "canvas_edit";
/// Both Canvas Record tools, in the order they are offered.
pub const CANVAS_NAMES: [&str; 2] = [CANVAS_READ, CANVAS_EDIT];
/// The tool that lists the Computers this Run may act on.
pub const LIST_COMPUTERS: &str = "list_computers";
/// The tool that copies one file between two Computers.
pub const TRANSFER_FILE: &str = "transfer_file";

/// The largest file `transfer_file` moves, in bytes.
///
/// It sits inside the channel's frame limit, so one transfer is one bounded
/// pair of frames rather than a stream the Space has to reassemble.
pub const MAX_TRANSFER_FILE_BYTES: usize = 16 * 1024 * 1024;
/// Creates an Automation for the acting User.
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

mod apps;
pub use apps::LEGACY_NAMES as LEGACY_APP_NAMES;
pub use apps::NAMES as APP_NAMES;

/// The semantic tools for an owner acting on their Local Computer.
#[must_use]
pub fn app_specs() -> Vec<ToolSpec> {
    apps::specs()
}

/// Returns the Hosted browser semantic tools, offered to a Hosted Computer
/// whose Worker desktop is available, whether or not the Model reads images.
#[must_use]
pub fn browser_specs() -> Vec<ToolSpec> {
    browser::specs()
}

/// Every current built-in tool, by its wire name.
///
/// The screen tools are built in and the loop parses them, but they are
/// offered only to a run that may work a screen; [`specs`] names the tools
/// every Bot has. The retired application tool names live in
/// [`LEGACY_APP_NAMES`] and are included by [`is_builtin`] for historical
/// replay without taking slots in this current vocabulary.
pub const NAMES: [&str; 82] = [
    SHELL,
    READ_FILE,
    WRITE_FILE,
    LIST_FILES,
    SKILL,
    RUN_SKILL_SCRIPT,
    HANDOFF_TO_BOT,
    TASK_CREATE,
    TASK_PLAN,
    TASK_LIST,
    TASK_RELEASE,
    TASK_FAIL,
    REMEMBER,
    FORGET,
    LIST_MEMORIES,
    SEARCH_HISTORY,
    READ_HISTORY,
    GROUP_READ,
    GROUP_SEARCH,
    CANVAS_READ,
    CANVAS_EDIT,
    LIBRARY_SEARCH,
    PLAN,
    ASK_USER,
    REQUEST_CREDENTIAL,
    LIST_CREDENTIALS,
    PROCESS_START,
    PROCESS_READ,
    PROCESS_WRITE,
    PROCESS_STOP,
    PROCESS_LIST,
    PRESENT_CARD,
    AUTOMATION_CREATE,
    AUTOMATION_LIST,
    AUTOMATION_UPDATE,
    AUTOMATION_PAUSE,
    AUTOMATION_DELETE,
    AUTOMATION_RUN,
    SPACE_LIST_BOTS,
    SPACE_LIST_COMPUTERS,
    SPACE_LIST_GROUPS,
    SPACE_LIST_CAPABILITIES,
    SPACE_CREATE_BOT,
    SPACE_UPDATE_BOT,
    SPACE_DELETE_BOT,
    SPACE_CREATE_GROUP,
    SPACE_ADD_GROUP_MEMBER,
    SPACE_REMOVE_GROUP_MEMBER,
    SPACE_SET_GROUP_GRANT,
    SPACE_REVOKE_GROUP_GRANT,
    SPACE_SUBSCRIBE_GROUP_BOT,
    SPACE_CREATE_BOARD,
    SPACE_UPDATE_BOARD,
    SPACE_DELETE_BOARD,
    SPACE_ROUTE_TO_BOARD,
    SPACE_LIST_BOARDS,
    SPACE_READ_BOARD,
    SPACE_UPDATE_GROUP,
    SPACE_READ_CONTEXT,
    SPACE_INFO,
    SPACE_ADD_COMPUTER,
    SPACE_ADD_SSH_COMPUTER,
    SPACE_GRANT_COMPUTER,
    SPACE_UNGRANT_COMPUTER,
    SPACE_MOVE_BOT,
    SPACE_ATTENTION_SUMMARY,
    SPACE_LIST_MEMBERS,
    SPACE_CREATE_INVITE,
    SCREENSHOT,
    SCREEN_ACT,
    BROWSER_NAVIGATE,
    BROWSER_SNAPSHOT,
    BROWSER_ACT,
    APP_NAMES[0],
    APP_NAMES[1],
    APP_NAMES[2],
    LOAD_TOOLS,
    LIST_COMPUTERS,
    TRANSFER_FILE,
    PRESENT_ACTION,
    BOT_TEMPLATE_INSPECT,
    BOT_TEMPLATE_STAGE,
];

/// Whether a built-in name is a Board Task operation.
pub fn is_task(name: &str) -> bool {
    matches!(
        name,
        TASK_CREATE | TASK_PLAN | TASK_LIST | TASK_RELEASE | TASK_FAIL
    )
}

/// The Record tools, which the loop answers itself without a Computer action.
pub const RECORD_NAMES: [&str; 10] = [
    REMEMBER,
    FORGET,
    LIST_MEMORIES,
    SEARCH_HISTORY,
    READ_HISTORY,
    GROUP_READ,
    GROUP_SEARCH,
    CANVAS_READ,
    CANVAS_EDIT,
    LIBRARY_SEARCH,
];

/// The credential tools, which the Space answers from its Vault.
pub const CREDENTIAL_NAMES: [&str; 2] = [REQUEST_CREDENTIAL, LIST_CREDENTIALS];

/// The Automation tools, which the Space answers from its record.
pub const AUTOMATION_NAMES: [&str; 6] = [
    AUTOMATION_CREATE,
    AUTOMATION_LIST,
    AUTOMATION_UPDATE,
    AUTOMATION_PAUSE,
    AUTOMATION_DELETE,
    AUTOMATION_RUN,
];

/// Returns whether a tool name is one the loop declares itself.
///
/// The current vocabulary plus the retired application tool names kept for
/// historical replay are built in; a server's tool is named by the server, so
/// it is never built in.
#[must_use]
pub fn is_builtin(name: &str) -> bool {
    NAMES.contains(&name) || LEGACY_APP_NAMES.contains(&name)
}

/// Returns whether a tool accepts the optional `summary` argument for live
/// progress.
///
/// Only the broad built-in tools take it; [`parse`] accepts and drops the
/// field before execution, and the recording layer sanitizes the raw value.
#[must_use]
pub fn takes_summary(tool: &str) -> bool {
    matches!(tool, SHELL | SCREEN_ACT | RUN_SKILL_SCRIPT)
}

/// Returns whether a tool is a Record tool the loop answers itself.
///
/// A Record tool reaches no Computer, asks no approval, and is never covered
/// by a lasting rule.
#[must_use]
pub fn is_memory(name: &str) -> bool {
    RECORD_NAMES.contains(&name)
}

/// Returns whether a tool is the plan tool, which runs no Computer action.
#[must_use]
pub fn is_plan(name: &str) -> bool {
    name == PLAN
}

/// Returns whether a tool is the navigation-only action bar tool.
#[must_use]
pub fn is_present_action(name: &str) -> bool {
    name == PRESENT_ACTION
}

/// Returns whether a tool is the declarative presentational Card tool.
#[must_use]
pub fn is_present_card(name: &str) -> bool {
    name == PRESENT_CARD
}

/// Returns whether a tool is one of the on-demand Bot template curation tools.
///
/// Both are Record operations the Space serves: they ask no approval, reach no
/// Computer, and are offered only to an attended, untainted Run in the
/// owner's 1:1 Chat with a non-Primary Bot.
#[must_use]
pub fn is_bot_template(name: &str) -> bool {
    matches!(name, BOT_TEMPLATE_INSPECT | BOT_TEMPLATE_STAGE)
}

/// Returns whether a tool is a credential tool, which runs no Computer action.
#[must_use]
pub fn is_credential(name: &str) -> bool {
    // `delete_credential` is retired from the offered tools, but a call
    // already in flight or replayed across the upgrade still reaches the
    // Vault path, where the Space records a plain refusal.
    CREDENTIAL_NAMES.contains(&name) || name == DELETE_CREDENTIAL
}

/// Returns whether a tool asks the User to take control of the Bot's screen.
///
/// A takeover request is a call the Space serves, not an action: it asks no
/// approval, runs nothing on the Computer, and no lasting rule covers it.
#[must_use]
pub fn is_takeover(name: &str) -> bool {
    name == REQUEST_TAKEOVER
}

/// Returns whether a tool asks the acting User a Question.
#[must_use]
pub fn is_question(name: &str) -> bool {
    name == ASK_USER
}

/// Returns whether a tool loads tool schemas on demand.
#[must_use]
pub fn is_load_tools(name: &str) -> bool {
    name == LOAD_TOOLS
}

/// Returns whether a tool operates on an Automation.
#[must_use]
pub fn is_automation(name: &str) -> bool {
    AUTOMATION_NAMES.contains(&name)
}

/// Returns whether a tool is a Computer tool, which a lasting rule can name.
#[must_use]
pub fn is_computer(name: &str) -> bool {
    matches!(name, SHELL | READ_FILE | WRITE_FILE | LIST_FILES)
        || is_screen(name)
        || is_process(name)
}

/// Returns whether a tool runs a managed process session.
#[must_use]
pub fn is_process(name: &str) -> bool {
    PROCESS_NAMES.contains(&name)
}

/// Returns whether a tool only reads or steers a session that already runs.
///
/// These four never ask a second card: the session exists only because the
/// Run started it, and the Computer refuses every request a Run did not make.
#[must_use]
pub fn is_process_lifecycle(name: &str) -> bool {
    matches!(
        name,
        PROCESS_READ | PROCESS_WRITE | PROCESS_STOP | PROCESS_LIST
    )
}

/// Returns the tool whose approval rules cover one process tool.
///
/// A managed start is a shell command under the same fence, so the User's
/// `shell` rules and consent cover it: the approval layer reads and writes its
/// rules as `shell`, and the card's own tool name stays `process_start` so the
/// record shows what the Bot asked for.
#[must_use]
pub fn approval_tool(name: &str) -> &str {
    if name == PROCESS_START { SHELL } else { name }
}

/// Which shell syntax a Run's `shell` and `process_start` tool schemas describe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellTarget {
    /// Every reachable Computer runs a POSIX shell (`sh`).
    #[default]
    Posix,
    /// Every reachable Computer runs PowerShell on Windows.
    PowerShell,
    /// The Run can reach both Windows PowerShell and POSIX Computers.
    Mixed,
}

/// Returns the tools every Bot has, assuming a POSIX shell.
#[must_use]
pub fn specs() -> Vec<ToolSpec> {
    specs_for(ShellTarget::Posix)
}

/// The optional `summary` property broad built-in tools advertise.
///
/// It carries a short intent phrase shown live on the User's progress bar and
/// approval cards; [`parse`] accepts and drops it so it never enters an
/// execution call.
fn summary_schema() -> serde_json::Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": MAX_SUMMARY_CHARS,
        "description": "Optional short intent phrase shown live on the user's progress bar and approval cards. Write it in the user's current language; never include a raw command or secret."
    })
}

/// The optional `assignee` property of the Task tools.
fn task_assignee_schema() -> serde_json::Value {
    json!({
        "type": "string",
        "description": "The id of a Bot in this Group or Board that works the Task; it may be you. A refusal lists the Bots you can name."
    })
}

/// Returns the tools every Bot has, tailored to the Run's shell family.
#[must_use]
pub fn specs_for(shell: ShellTarget) -> Vec<ToolSpec> {
    let shell_description = match shell {
        ShellTarget::Posix => format!(
            "Run a POSIX shell command in the Bot's Computer workspace. \
             The output is the command's exit code, stdout, and stderr. \
             A command has a {} second limit; split long tasks or start them \
             in the background and poll.",
            DEFAULT_TIMEOUT.as_secs()
        ),
        ShellTarget::PowerShell => format!(
            "Run a PowerShell command on the Bot's Windows Computer (use PowerShell \
             syntax, not POSIX/bash). The output is the command's exit code, stdout, \
             and stderr. A command has a {} second limit; split long tasks or start \
             them in the background and poll.",
            DEFAULT_TIMEOUT.as_secs()
        ),
        ShellTarget::Mixed => format!(
            "Run a shell command on the target Computer using its shell (PowerShell \
             on Windows; POSIX sh on Unix, Hosted, or SSH). The output is the \
             command's exit code, stdout, and stderr. A command has a {} second \
             limit; split long tasks or start them in the background and poll.",
            DEFAULT_TIMEOUT.as_secs()
        ),
    };
    let shell_command_description = match shell {
        ShellTarget::Posix => "The command line to run.",
        ShellTarget::PowerShell => "The PowerShell command line to run.",
        ShellTarget::Mixed => "The command line in the target Computer's shell.",
    };
    let mut tools = vec![
        ToolSpec {
            name: SHELL.to_owned(),
            description: shell_description,
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": shell_command_description},
                    "summary": summary_schema()
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: READ_FILE.to_owned(),
            description: "Read a text or image file in the Bot's Computer workspace.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "The path inside the workspace."}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: WRITE_FILE.to_owned(),
            description: "Write or append to a file in the Bot's Computer workspace.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "The path inside the workspace."},
                    "content": {"type": "string", "description": "The content to write, or to append when append is true."},
                    "append": {"type": "boolean", "description": "When true, append content to the file instead of overwriting it. Defaults to false."}
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: LIST_FILES.to_owned(),
            description: "List a directory in the Bot's Computer workspace.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "The directory path inside the workspace."}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SKILL.to_owned(),
            description: "Load the body of a skill the Bot has, by name. Call it when the \
                           task matches the skill's description, then follow the body. \
                           Name one of its references to read that text instead."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "The skill's name."},
                    "reference": {
                        "type": "string",
                        "description": "An exact reference name listed by the skill; it is never resolved as a path."
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: RUN_SKILL_SCRIPT.to_owned(),
            description: "Run a script a skill carries on the Bot's Computer, inside the \
                          Workspace, and return its output."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "skill": {"type": "string", "description": "The skill's name."},
                    "script": {"type": "string", "description": "The script's file name within the skill."},
                    "arguments": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "The arguments passed after the script."
                    },
                    "summary": summary_schema()
                },
                "required": ["skill", "script"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: HANDOFF_TO_BOT.to_owned(),
            description: "Hand the next stage in this Thread to another Bot in this Group \
                          (sequential single-owner handoff; visible in the Thread). For \
                          parallel work or multi-step pipelines with dependencies, create \
                          Tasks with task_create instead."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "to": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 200,
                        "description": "Target Bot member in this Group: either its Bot id or its exact Bot name."
                    },
                    "text": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 8000,
                        "description": "Clear instruction and context for the next stage the target Bot will own. Visible in this Thread."
                    }
                },
                "required": ["to", "text"],
                "additionalProperties": false
            }),
        },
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
        ToolSpec {
            name: REMEMBER.to_owned(),
            description:
                "Remember one thing for a later run. The conversation decides the scope, so do \
                          not name one. A `rule` is a lasting instruction from the User's words; \
                          a `note` is data the Bot noticed. Keep credentials in the Vault, never \
                          in memory. This changes nothing on the Computer and needs no approval."
                    .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["rule", "note"],
                        "description": "A lasting instruction or the Bot's own note."
                    },
                    "text": {
                        "type": "string",
                        "description": "What to remember."
                    },
                    "replaces": {
                        "type": "array",
                        "items": {"type": "string", "format": "uuid"},
                        "description": "Entries this write replaces."
                    }
                },
                "required": ["kind", "text"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: FORGET.to_owned(),
            description: "Forget memory entries by id or by exact text. The acting User clears \
                          their own rules, the notes the Bot wrote while acting for them, and, in \
                          a Group, a note another member's turn wrote. The owner clears any \
                          entry in scope. This changes nothing on the Computer and needs no \
                          approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ids": {
                        "type": "array",
                        "items": {"type": "string", "format": "uuid"},
                        "description": "The entries to forget."
                    },
                    "text": {
                        "type": "string",
                        "description": "The exact text of one entry to forget."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: LIST_MEMORIES.to_owned(),
            description:
                "List the memory entries that apply in this conversation, and the characters \
                          each kind uses of its limit. This changes nothing."
                    .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SEARCH_HISTORY.to_owned(),
            description: "Find earlier Messages in this conversation, including compacted ones. \
                          Every word in `query` must appear. Omit `query`, `thread`, and `author` \
                          to list a Group's Threads or a Chat's latest Messages. Follow with \
                          `read_history` for exact text. Read-only; no approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "maxLength": 256,
                        "description": "Words to find; every word must appear. Omit to list recent history."
                    },
                    "thread": {
                        "type": "string",
                        "format": "uuid",
                        "description": "In a Group, search only this Thread."
                    },
                    "author": {
                        "type": "string",
                        "enum": ["user", "bot"],
                        "description": "Only Messages written by a User or by a Bot."
                    },
                    "since": {
                        "type": "string",
                        "description": "Start of the range: RFC 3339 or YYYY-MM-DD."
                    },
                    "until": {
                        "type": "string",
                        "description": "End of the range: RFC 3339 or YYYY-MM-DD."
                    },
                    "before_seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Return matches older than this Message cursor."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 20,
                        "description": "How many matches; default 10."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: READ_HISTORY.to_owned(),
            description: "Read earlier Messages, including ones a summary replaced, or one tool \
                          call's original result from this Run. Read a window with `around_seq`, \
                          `after_seq`, or `before_seq`, or none for the latest Messages. Read a \
                          pruned result with `call_id`. This changes nothing and needs no \
                          approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "around_seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Read the Messages around this cursor."
                    },
                    "after_seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Read Messages after this cursor, oldest first."
                    },
                    "before_seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Read the newest Messages before this cursor, oldest first."
                    },
                    "thread": {
                        "type": "string",
                        "format": "uuid",
                        "description": "In a Group, read only this Thread."
                    },
                    "call_id": {
                        "type": "string",
                        "maxLength": 256,
                        "description": "The tool call whose original result to read."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Bytes to skip in a recorded result; default 0."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "How many Messages (1..=40, default 20), or how many bytes of a recorded result (1..=24576, default 16384)."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: GROUP_READ.to_owned(),
            description: "List the current Group's most recently active Threads \
                          without `thread`, or read one Thread's Messages, including a Board \
                          Task's work log, with `thread`. It reads the latest state, is \
                          read-only, asks no approval, and its results are data."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "thread": {
                        "type": "string",
                        "format": "uuid",
                        "description": "The Thread to read; omit to list the Group's recent Threads."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "How many Threads, or Messages with `thread`; default 20 or 50."
                    },
                    "before": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "List Threads, or read Messages, older than this Message cursor."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: GROUP_SEARCH.to_owned(),
            description: "Search the current Group's history (Messages, their File names, \
                          and its Canvas) and return matching snippets with thread ids and \
                          a Canvas hit when it matches; use `group_read` for a whole Thread \
                          and `canvas_read` for the Canvas. This changes nothing and needs \
                          no approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 256,
                        "description": "Words to find; every word must appear."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 30,
                        "description": "How many matches; default 10."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: CANVAS_READ.to_owned(),
            description: "Read the current Group's shared Markdown Canvas: the living \
                          goals, specs, repo links, and notes its members keep. An empty \
                          Canvas answers revision 0 and empty content. This changes \
                          nothing, asks no approval, and its answer is data."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: CANVAS_EDIT.to_owned(),
            description: "Edit the current Group's shared Markdown Canvas with the revision \
                          you read. `old_text` and `new_text` replace one exact occurrence; \
                          without `old_text`, `new_text` is the whole Canvas (empty clears). \
                          A stale revision answers a conflict: read again. No approval; the \
                          result is data."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "expected_revision": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "The revision you read; 0 writes the first Canvas."
                    },
                    "old_text": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Text that appears exactly once; omit to write the whole Canvas."
                    },
                    "new_text": {
                        "type": "string",
                        "description": "Its replacement, or the whole Canvas when `old_text` is absent; an empty string clears it."
                    }
                },
                "required": ["expected_revision", "new_text"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: LIBRARY_SEARCH.to_owned(),
            description: "Find Files and Pages in this Conversation or Board's Library by name \
                          or title, including a Board's reference Files. A shared Group or \
                          Board hides private OwnerOnly/People Pages. Metadata only, never \
                          document text: read with `neha file get` or `neha page get`. \
                          Read-only; no approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "maxLength": 256,
                        "description": "Text to find in a File name or Page title; omit to list recent items."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["all", "file", "page"],
                        "description": "Files, Pages, or both; default all."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 20,
                        "description": "How many items, newest first; default 10."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PLAN.to_owned(),
            description: "Set the plan for this request: the flat list of lines the Bot will \
                          work through, oldest first. Every call replaces the whole list, and \
                          an empty list clears it. Update an entry when it finishes; not every \
                          action needs one."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "entries": {
                        "type": "array",
                        "description": "The whole plan, oldest line first; an empty list clears it.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": {
                                    "type": "string",
                                    "description": "One line of work."
                                },
                                "state": {
                                    "type": "string",
                                    "enum": ["pending", "doing", "done"],
                                    "description": "Not started, being worked on, or finished."
                                }
                            },
                            "required": ["title", "state"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["entries"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: ASK_USER.to_owned(),
            description: "Ask the acting User a Question and wait for their answer. Use options \
                          only when the User should choose from 2 to 6 fixed answers. The answer \
                          is the User's own text or the selected option's text; a skip or an \
                          unattended expiry returns \"skipped\" or \"expired\"."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "text": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 2000,
                        "description": "The Question the User reads."
                    },
                    "options": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 6,
                        "items": {"type": "string", "minLength": 1, "maxLength": 80},
                        "description": "Optional fixed answers the User may choose."
                    },
                    "detail": {
                        "type": "string",
                        "maxLength": 4000,
                        "description": "Optional detail shown with the Question."
                    }
                },
                "required": ["text"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: REQUEST_CREDENTIAL.to_owned(),
            description: "Ask the acting User for a credential or one-off secure input (password, \
                          token, or OTP). Secrets never enter this conversation. Use a built-in \
                          `template` or custom `schema` (not both); `defaults` pre-fills public \
                          fields; set `ephemeral_only: true` for one-time codes."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "label": {
                        "type": "string",
                        "description": "The card's title, which the User reads."
                    },
                    "purpose": {
                        "type": "string",
                        "description": "Why you need it and what you will use it for."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["secret"],
                        "description": "Optional entry kind; defaults to `secret`."
                    },
                    "name": {
                        "type": "string",
                        "description": "The entry's name (lower-case letters, digits, and dashes). Required unless `ephemeral_only` is true."
                    },
                    "replace": {
                        "type": "boolean",
                        "description": "Replace an entry of this name instead of refusing the request."
                    },
                    "ephemeral_only": {
                        "type": "boolean",
                        "description": "Collect a one-off answer for this Run only (such as an OTP code). Never saved to the Vault and never reuses an existing entry."
                    },
                    "template": {
                        "type": "string",
                        "enum": ["secret", "ssh", "login", "database", "contact", "custom"],
                        "description": "A built-in entry shape; omit it for a single secret value."
                    },
                    "schema": {
                        "type": "object",
                        "description": "A custom entry's flat JSON Schema: object type, an ordered `fields` array, and required names.",
                        "properties": {
                            "type": {
                                "type": "string",
                                "enum": ["object"]
                            },
                            "fields": {
                                "type": "array",
                                "minItems": 1,
                                "maxItems": 12,
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "key": {"type": "string"},
                                        "type": {
                                            "type": "string",
                                            "enum": ["string", "integer", "number", "boolean"]
                                        },
                                        "title": {"type": "string"},
                                        "description": {"type": "string"},
                                        "default": {},
                                        "enum": {
                                            "type": "array",
                                            "items": {"type": "string"}
                                        },
                                        "format": {
                                            "type": "string",
                                            "enum": ["uri", "email", "multiline", "one_time_code"]
                                        },
                                        "x-secret": {"type": "boolean"}
                                    },
                                    "required": ["key", "title", "type"],
                                    "additionalProperties": false
                                }
                            },
                            "required": {
                                "type": "array",
                                "items": {"type": "string"}
                            }
                        },
                        "required": ["type", "fields"],
                        "additionalProperties": false
                    },
                    "defaults": {
                        "type": "object",
                        "description": "Prefilled values for non-secret fields, keyed by property name."
                    }
                },
                "required": ["label", "purpose"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: LIST_CREDENTIALS.to_owned(),
            description: "List the Vault entries you may use, with their names, labels, \
                          templates, hints, public values, and where secret values arrive. \
                          Secret values are never shown."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
    ];
    tools.extend(process_specs(shell));
    tools.push(present_card_spec());
    tools
}

/// Returns the managed process tool schemas.
///
/// The Model needs to tell these from `shell`: a managed session outlives its
/// answer, keeps running, and is read and steered later. The descriptions say
/// what the bounds are, so a refused call names a fix the Model can make.
fn process_specs(shell: ShellTarget) -> Vec<ToolSpec> {
    let start_description = match shell {
        ShellTarget::Posix => {
            "Start a process or terminal session; it ends with this Run unless background."
        }
        ShellTarget::PowerShell => {
            "Start a PowerShell process session; it ends with this Run unless background."
        }
        ShellTarget::Mixed => {
            "Start a process or terminal session in the target Computer's shell; it ends with \
             this Run unless background."
        }
    };
    let start_command_description = match shell {
        ShellTarget::Posix => "Command line to run.",
        ShellTarget::PowerShell => "PowerShell command line to run.",
        ShellTarget::Mixed => "Command line in the target Computer's shell.",
    };
    vec![
        ToolSpec {
            name: PROCESS_START.to_owned(),
            description: start_description.to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": start_command_description},
                    "cwd": {"type": "string", "description": "Working directory."},
                    "pty": {
                        "type": "boolean",
                        "description": "Use a pseudo-terminal (one combined stream)."
                    },
                    "wait_ms": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_PROCESS_START_WAIT_MS,
                        "description": "Wait for first output, in ms. Default 1000."
                    },
                    "background": {
                        "type": "boolean",
                        "description": "Keep it running after this Run ends."
                    },
                    "label": {"type": "string", "description": "Short intent phrase shown live on the user's progress bar, process list, and approval cards. Write it in the user's current language; never include a raw command or secret."},
                    "notify_on_exit": {
                        "type": "boolean",
                        "description": "Wake this chat on exit. Default true."
                    },
                    "watch_idle_secs": {
                        "type": "integer",
                        "minimum": MIN_PROCESS_WATCH_IDLE_SECS,
                        "maximum": MAX_PROCESS_WATCH_IDLE_SECS,
                        "description": "Wake this chat after output silence."
                    },
                    "watch_max_secs": {
                        "type": "integer",
                        "minimum": MIN_PROCESS_WATCH_MAX_SECS,
                        "maximum": MAX_PROCESS_WATCH_MAX_SECS,
                        "description": "Longest silence wait. Default 600."
                    }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PROCESS_READ.to_owned(),
            description: format!(
                "Read session output by cursor, waiting up to {} ms; `screen` renders the terminal.",
                MAX_PROCESS_WAIT_MS
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "Session id."},
                    "stdout_cursor": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Last stdout cursor; omit for 0."
                    },
                    "stderr_cursor": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Last stderr cursor."
                    },
                    "wait_ms": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_PROCESS_WAIT_MS,
                        "description": "Max wait in ms. Default 1000."
                    },
                    "wait_for_exit": {
                        "type": "boolean",
                        "description": "Wait for exit or wait_ms."
                    },
                    "view": {
                        "type": "string",
                        "enum": ["stream", "screen"],
                        "description": "`screen` renders the terminal."
                    },
                    "watch_idle_secs": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_PROCESS_WATCH_IDLE_SECS,
                        "description": "Rearm silence wake; 0 cancels. Background only."
                    }
                },
                "required": ["session_id"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PROCESS_WRITE.to_owned(),
            description: "Write text or one signal: interrupt is Ctrl-C, eof closes input."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "The session to write into."},
                    "input": {
                        "type": "string",
                        "maxLength": MAX_PROCESS_INPUT_BYTES,
                        "description": "Text to deliver."
                    },
                    "signal": {
                        "type": "string",
                        "enum": ["interrupt", "eof"],
                        "description": "One signal instead of text."
                    },
                    "watch_idle_secs": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_PROCESS_WATCH_IDLE_SECS,
                        "description": "Rearm silence wake after writing; 0 cancels."
                    }
                },
                "required": ["session_id"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PROCESS_STOP.to_owned(),
            description: "Stop a session and its process tree.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "The session to stop."}
                },
                "required": ["session_id"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PROCESS_LIST.to_owned(),
            description: "List this Run's sessions and your background processes.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
    ]
}

/// Returns the Automation tool schemas.
///
/// A Run loads these on demand through `load_tools`: they are not part of
/// [`specs`], so an ordinary conversation never offers them up front.
#[must_use]
pub fn automation_specs() -> Vec<ToolSpec> {
    let work =
        json!({"type": "string", "format": "uuid", "description": "The Automation identifier."});
    let when = automation_when_schema();
    vec![
        ToolSpec {
            name: AUTOMATION_CREATE.to_owned(),
            description: "Create an Automation for the acting User in this Conversation. Translate timing into the structured `when` trigger. Result has `message`; after saving, confirm the schedule to the User from `message`, keeping its date, time, weekday, and zone exact and never computing them yourself, then end this turn — do not test-run it or install dependencies unless explicitly asked to run now or check the environment. On `space_paused: true`, say it is saved but all Automations are paused until resumed."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "prompt": {"type": "string", "minLength": 1, "maxLength": 16384},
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
            description: "Change an Automation's name, trigger, prompt, or paused state. Only its creator or the Bot owner may. Call only when the User explicitly asks this turn to change an existing Automation. Result has `message`; confirm the change from it, keeping its date, time, weekday, and zone exact and never computing them yourself."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "work": work,
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "trigger": when,
                    "prompt": {"type": "string", "minLength": 1, "maxLength": 16384},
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
fn automation_when_schema() -> serde_json::Value {
    json!({
        "description": "A structured schedule or Watcher trigger. For statutory workdays, such as China's adjusted working days, use `workdays` with calendar CN and a local HH:MM time.",
        "oneOf": [
            {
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
            },
            {
                "type": "object",
                "properties": {
                    "kind": {"const": "watch"},
                    "command": {"type": "string", "minLength": 1, "maxLength": 16384},
                    "every_seconds": {"type": "integer", "minimum": 300, "description": "Defaults to 900 seconds."}
                },
                "required": ["kind", "command"],
                "additionalProperties": false
            }
        ]
    })
}

/// Returns the tools a parent Run uses to manage its Subagents.
///
/// A Subagent Run never offers these: its work is delegated, and it has no
/// Conversation of its own to manage.
#[must_use]
pub fn subagent_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: SUBAGENT_SPAWN.to_owned(),
            description: "Start a background Subagent on a long task. It works in its own \
                          isolated context while this Conversation stays responsive. It cannot \
                          talk to the User; its final answer comes back to you. Tell it exactly \
                          what to do and what to write to the shared workspace."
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

/// Returns the screen tools, which a run offers when its Bot may work its
/// screen.
///
/// A screenshot is the picture the Model reads. `screen_act` runs an ordered
/// batch of pointer, keyboard, and wait actions in one Action, and takes a
/// fresh picture at its end unless the call asks it not to. A click, a move,
/// or a drag names a coordinate in the picture the last screenshot returned,
/// because that is the picture the Model saw. The Computer maps it back to the
/// display's pixels.
#[must_use]
pub fn screen_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: SCREENSHOT.to_owned(),
            description: "Take a picture of the Bot's screen. The picture is this tool's result, \
                          and every click or move names a coordinate in it."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SCREEN_ACT.to_owned(),
            description: "Run one or more screen actions in order. Coordinates refer to the last \
                          screenshot's picture. Returns a fresh screenshot after the last action \
                          unless observe is false."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "actions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_SCREEN_ACTIONS,
                        "description": "Ordered screen actions to run in sequence. Batch predictable steps (e.g. click, type, key); stop before anything you must inspect.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {
                                    "type": "string",
                                    "enum": [
                                        "left_click", "double_click", "triple_click", "right_click",
                                        "mouse_move", "left_click_drag", "left_mouse_down",
                                        "left_mouse_up", "type", "type_secret", "key", "scroll",
                                        "cursor_position", "wait"
                                    ]
                                },
                                "x": {"type": "integer", "minimum": 0},
                                "y": {"type": "integer", "minimum": 0},
                                "start_x": {"type": "integer", "minimum": 0},
                                "start_y": {"type": "integer", "minimum": 0},
                                "end_x": {"type": "integer", "minimum": 0},
                                "end_y": {"type": "integer", "minimum": 0},
                                "text": {"type": "string", "maxLength": MAX_TYPE_CHARS},
                                "entry": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": neha::vault::MAX_NAME_BYTES,
                                    "description": "Vault entry name for `type_secret`."
                                },
                                "field": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": neha::vault::MAX_FIELD_KEY_BYTES,
                                    "description": "Optional secret field key for `type_secret`; defaults to the entry's sole secret field."
                                },
                                "keys": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": MAX_KEY_CHARS
                                },
                                "direction": {
                                    "type": "string",
                                    "enum": ["up", "down", "left", "right"],
                                    "description": "The wheel direction. A Hosted screen scrolls vertically and horizontally."
                                },
                                "amount": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "maximum": MAX_SCROLL_AMOUNT
                                },
                                "ms": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "maximum": MAX_WAIT_MS
                                }
                            },
                            "required": ["kind"],
                            "additionalProperties": false
                        }
                    },
                    "observe": {
                        "type": "boolean",
                        "description": "Capture and return a fresh screenshot after the last action (default true)."
                    },
                    "summary": summary_schema()
                },
                "required": ["actions"],
                "additionalProperties": false
            }),
        },
    ]
}

/// Returns the takeover request, which a run offers when its Bot has a screen
/// a User can take control of.
#[must_use]
pub fn takeover_spec() -> ToolSpec {
    ToolSpec {
        name: REQUEST_TAKEOVER.to_owned(),
        description: "Ask the User to take control of the screen, for a sign-in or a decision \
                      only they can make. The run waits for them; Not now continues without \
                      them."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "reason": {
                    "type": "string",
                    "maxLength": neha::record::MAX_TAKEOVER_TEXT_BYTES,
                    "description": "What the User should do, in one sentence."
                }
            },
            "required": ["reason"],
            "additionalProperties": false
        }),
    }
}

/// The tools a Run sees only while it may act on a granted Computer.
#[must_use]
pub fn multi_computer_specs() -> Vec<ToolSpec> {
    vec![list_computers_spec(), transfer_file_spec()]
}

/// Returns whether one built-in Computer tool takes the optional `computer`
/// argument when the Run has more than one Computer.
#[must_use]
pub fn offers_computer_parameter(name: &str) -> bool {
    matches!(
        name,
        SHELL | READ_FILE | WRITE_FILE | LIST_FILES | RUN_SKILL_SCRIPT
    ) || is_process(name)
}

/// Adds the optional `computer` argument to one Computer tool.
///
/// A Run with one Computer never calls this, so its schemas stay byte for byte
/// what they always were.
pub fn with_computer_parameter(spec: &mut ToolSpec) {
    let Some(properties) = spec
        .parameters
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    properties.insert(
        "computer".to_owned(),
        json!({
            "type": "string",
            "description": "Optional target Computer name or ID. Omit to use your Home Computer."
        }),
    );
}

/// Returns the tool that lists the Run's Home and granted Computers.
#[must_use]
pub fn list_computers_spec() -> ToolSpec {
    ToolSpec {
        name: LIST_COMPUTERS.to_owned(),
        description: "List the Computers this Chat may act on, with their kind, live status, \
                      and which capabilities each offers. Read-only and approval-free."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
    }
}

/// Returns the tool that copies one file between two Computers.
#[must_use]
pub fn transfer_file_spec() -> ToolSpec {
    ToolSpec {
        name: TRANSFER_FILE.to_owned(),
        description: "Copy one file between Computers' separate filesystems. Both ends are \
                      checked against the Bot's read and write access before anything is read \
                      or written."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "from_computer": {
                    "type": "string",
                    "description": "Optional source Computer name or ID. Omit for the Home Computer."
                },
                "from_path": {
                    "type": "string",
                    "description": "The source file's path on its Computer."
                },
                "to_computer": {
                    "type": "string",
                    "description": "Optional destination Computer name or ID. Omit for the Home Computer."
                },
                "to_path": {
                    "type": "string",
                    "description": "The destination file's path on its Computer."
                }
            },
            "required": ["from_path", "to_path"],
            "additionalProperties": false
        }),
    }
}

/// The most tools one `load_tools` call loads.
const MAX_LOAD_TOOLS: usize = 16;

/// The longest tool name or search query, in characters.
const MAX_LOAD_CHARS: usize = 200;

/// Returns the on-demand tool loader, which a run offers when its discovered
/// MCP catalog is larger than its direct-exposure limit or it may load the
/// built-in `neha` or `automation` group.
#[must_use]
pub fn load_tools_spec() -> ToolSpec {
    ToolSpec {
        name: LOAD_TOOLS.to_owned(),
        description: "Load the schemas of MCP tools and the built-in `neha` (Space management) \
                      and `automation` tools into this Run's tool list before calling them. Pass \
                      exact names from the catalog in `tools` (e.g. `space_info`), or a `query` \
                      to search group and server names, tool names, and descriptions."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "tools": {
                    "type": "array",
                    "items": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_LOAD_CHARS
                    },
                    "minItems": 1,
                    "maxItems": MAX_LOAD_TOOLS,
                    "description": "Exact tool names from the catalog (e.g. 'linear/list_issues', a model-facing MCP name, or a `neha`/`automation` tool name) to add to your tool list."
                },
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_LOAD_CHARS,
                    "description": "Optional keyword search across group and server names, tool names, and descriptions."
                }
            },
            "additionalProperties": false
        }),
    }
}

/// What one tool call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// An action for the Computer.
    Computer(Action),
    /// A managed process or terminal session on the Computer.
    ///
    /// The loop records it like a Computer action, but its frame is answered
    /// beside the Computer's serial work so a read that waits for output holds
    /// nothing else behind it.
    Process(neha::computer::ProcessCall),
    /// A tool the Space serves itself.
    Space(SpaceCall),
    /// A record operation on the Bot's memory.
    Memory(MemoryCall),
    /// A record operation on the run's plan.
    Plan(PlanCall),
    /// A record operation on the Conversation's Subagents.
    Subagent(SubagentCall),
    /// An operation on the Vault the Space keeps.
    Vault(VaultCall),
    /// A Question the acting User answers.
    Question(QuestionInput),
}

impl Call {
    /// Binds the Model's identifier for this call to a call whose one write
    /// it keys.
    ///
    /// A `task_plan` writes once per call: a resumed step that replays the
    /// same call replays its first answer instead of planning twice. Every
    /// other call ignores the identifier.
    pub fn bind_call_id(&mut self, id: &str) {
        if let Self::Space(SpaceCall::Task(TaskCall::Plan { call, .. })) = self {
            id.clone_into(call);
        }
    }
}

/// What one Vault tool call asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum VaultCall {
    /// Ask the acting User for one entry.
    Request {
        /// The card's title.
        label: String,
        /// Why the Bot asks.
        purpose: String,
        /// The kind of entry.
        kind: VaultKind,
        /// The name the entry takes; absent when `ephemeral_only` lets the
        /// Space derive a one-off identifier.
        name: Option<String>,
        /// Whether the request may replace an entry of this name.
        replace: bool,
        /// Whether the request collects a one-off value that must never be
        /// saved to the Vault or reuse an existing entry.
        ephemeral_only: bool,
        /// The built-in shape the request starts from, when it names one.
        ///
        /// `None` is the single-value `secret` entry every earlier request
        /// asked for; `Some(VaultTemplate::Custom)` takes its shape from
        /// [`Self::Request::schema`].
        template: Option<VaultTemplate>,
        /// The fields a custom entry declares.
        ///
        /// The loop parses and keeps this shape; whether it is usable next to
        /// a template is the Space's decision.
        schema: Option<VaultSchema>,
        /// The non-secret values a card starts with, keyed by property name.
        defaults: Option<BTreeMap<String, serde_json::Value>>,
    },
    /// List the entries the Bot may use.
    List,
    /// Delete one entry the Bot may use.
    Delete {
        /// The entry's name.
        name: String,
    },
}

// A schema holds JSON values, which compare totally. The marker keeps the
// calls comparable by `Eq` for the record tools that carry them.
impl Eq for VaultCall {}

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

/// The text the Model reads after the User saved a credential request.
///
/// The saved request's answer is derived from its name the same way every
/// time, so a replay returns the result the Model read first.
#[must_use]
pub fn request_output(name: &str) -> String {
    format!("Saved the Vault entry \"{name}\". Its value never enters this conversation.")
}

/// One entry a Bot may use, as the Vault tools report it.
///
/// It holds only what a Bot may read: the entry's name, its label, its
/// template, its hint, its non-secret values, and where its secret fields are
/// delivered. No secret value is part of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListedCredential {
    /// The entry's name, which also derives its variables.
    pub name: String,
    /// The title the User gave the entry.
    pub label: String,
    /// The built-in shape, or `None` for the single-value secret entry.
    pub template: Option<VaultTemplate>,
    /// When to use the entry.
    pub hint: String,
    /// The non-secret fields the entry holds.
    pub values: BTreeMap<String, serde_json::Value>,
    /// Where the entry's secret fields reach an action.
    pub variables: Vec<VaultVariable>,
}

/// The text the Model reads for one Vault listing.
///
/// A listing with no entry says so directly instead of returning an empty
/// header; the Bot reads the difference without parsing. Every other listing
/// names each entry's name, template, label, hint, non-secret values, and
/// delivery in a fixed order, so a replay reads the same text. A missing label
/// drops the label and its separator, a missing hint drops the dash that
/// introduces it, and an entry with neither ends its line at the template.
#[must_use]
pub fn list_output(entries: &[ListedCredential]) -> String {
    if entries.is_empty() {
        return "The Vault holds no entry you may use.".to_owned();
    }
    let mut text = String::from("The Vault holds these entries you may use:");
    for entry in entries {
        let template = entry.template.unwrap_or(VaultTemplate::Secret);
        text.push_str(&format!("\n- {} ({template})", entry.name));
        match (entry.label.is_empty(), entry.hint.is_empty()) {
            (false, false) => {
                text.push_str(&format!(": {} — {}", entry.label, entry.hint));
            }
            (false, true) => text.push_str(&format!(": {}", entry.label)),
            (true, false) => text.push_str(&format!(": {}", entry.hint)),
            (true, true) => {}
        }
        push_values(&mut text, &entry.values, "  ");
        push_variables(&mut text, &entry.variables, "  ");
    }

    text
}

/// The text the Model reads when a request is answered by an entry.
///
/// The same text answers a newly saved entry and an existing entry the User
/// let this Run reuse: the Bot reads where the secret fields arrive, never
/// their values.
#[must_use]
pub fn granted_output(entry: &ListedCredential) -> String {
    let mut text = format!(
        "The Vault entry \"{}\" is saved and authorized.",
        entry.name
    );
    push_values(&mut text, &entry.values, "");
    push_variables(&mut text, &entry.variables, "");
    text.push_str("\nIts secret values never enter this conversation.");

    text
}

/// Appends one entry's non-secret values, sorted by key and rendered as JSON.
fn push_values(text: &mut String, values: &BTreeMap<String, serde_json::Value>, indent: &str) {
    if values.is_empty() {
        return;
    }
    let rendered: Vec<String> = values
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    text.push_str(&format!("\n{indent}values: {}", rendered.join(", ")));
}

/// Appends where one entry's secret fields are delivered, in a fixed order.
fn push_variables(text: &mut String, variables: &[VaultVariable], indent: &str) {
    let mut variables: Vec<&VaultVariable> = variables.iter().collect();
    variables.sort_by(|left, right| {
        left.variable
            .cmp(&right.variable)
            .then(left.file.cmp(&right.file))
    });
    for variable in variables {
        let delivery = if variable.file { "file_env" } else { "env" };
        text.push_str(&format!("\n{indent}{delivery}: {}", variable.variable));
    }
}

/// What one memory tool call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryCall {
    /// Write one entry, replacing the entries it names.
    Remember {
        /// Its kind.
        kind: MemoryKind,
        /// Where it applies.
        ///
        /// `None` lets the conversation decide, which is what a Model call
        /// does. A recorded call may name the scope it was written with.
        scope: Option<MemoryScope>,
        /// Its text.
        text: String,
        /// The entries it replaces.
        replaces: Vec<Id>,
    },
    /// Remove the entries an id or a text names.
    Forget {
        /// The entries to remove.
        ids: Vec<Id>,
        /// The exact text of one entry to remove.
        text: Option<String>,
    },
    /// Read the entries that apply in the conversation.
    List,
    /// Search earlier Messages, or list a Group's recent Threads.
    SearchHistory(SearchHistoryCall),
    /// Read earlier Messages, or one recorded tool result.
    ReadHistory(ReadHistoryCall),
    /// List a Group's recent Threads, or read one Thread.
    GroupRead(GroupReadCall),
    /// Search a Group's history.
    GroupSearch(GroupSearchCall),
    /// Find the Bot's Files and Pages by name or title.
    LibrarySearch(LibrarySearchCall),
    /// Read a Group's shared Markdown Canvas.
    CanvasRead,
    /// Edit a Group's shared Markdown Canvas under its revision.
    CanvasEdit(CanvasEditCall),
}

/// The most words one `search_history` call matches.
pub const MAX_HISTORY_TERMS: usize = 8;

/// The longest `search_history` query, in UTF-8 bytes.
pub const MAX_HISTORY_QUERY_BYTES: usize = 256;

/// The most Messages one `read_history` window returns.
pub const MAX_HISTORY_MESSAGES: usize = 40;

/// The Messages one `read_history` window returns when it names no limit.
pub const DEFAULT_HISTORY_MESSAGES: usize = 20;

/// The longest recorded tool result one `read_history` call reads.
pub const MAX_HISTORY_RESULT_BYTES: usize = 24 * 1024;

/// The bytes one `read_history` call reads when it names no limit.
pub const DEFAULT_HISTORY_RESULT_BYTES: usize = 16 * 1024;

/// The longest tool-call identifier `read_history` accepts.
pub const MAX_HISTORY_CALL_ID_BYTES: usize = 256;

/// The most Tasks one `task_plan` call creates.
pub const MAX_TASK_PLAN_TASKS: usize = 50;

/// The most Group Threads one `group_read` call lists.
pub const MAX_GROUP_THREADS: usize = 50;

/// The Group Threads one `group_read` call lists when it names no limit.
pub const DEFAULT_GROUP_THREADS: usize = 20;

/// The most Messages one `group_read` Thread read returns.
pub const MAX_GROUP_MESSAGES: usize = 100;

/// The Messages one `group_read` Thread read returns when it names no limit.
pub const DEFAULT_GROUP_MESSAGES: usize = 50;

/// The most matches one `group_search` call returns.
pub const MAX_GROUP_MATCHES: usize = 30;

/// The matches one `group_search` call returns when it names no limit.
pub const DEFAULT_GROUP_MATCHES: usize = 10;

/// The writer a history search may name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryAuthor {
    /// A User.
    User,
    /// A Bot.
    Bot,
}

/// What one `search_history` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHistoryCall {
    /// The words every match must hold, in the order the Model wrote them; an
    /// empty list lists a Group's Threads or a Chat's recent Messages.
    pub terms: Vec<String>,
    /// One Group Thread to search, when the call names it.
    pub thread: Option<Id>,
    /// One writer kind to match, when the call names it.
    pub author: Option<HistoryAuthor>,
    /// The earliest time a match may carry.
    pub since: Option<Timestamp>,
    /// The latest time a match may carry.
    pub until: Option<Timestamp>,
    /// The cursor every match stays older than.
    pub before_seq: Option<Seq>,
    /// How many matches to return.
    pub limit: usize,
}

/// What one `group_read` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupReadCall {
    /// One Group Thread to read, when the call names it.
    pub thread: Option<Id>,
    /// How many Threads or Messages to return.
    pub limit: usize,
    /// The cursor every Thread or Message stays older than.
    pub before: Option<Seq>,
}

/// What one `group_search` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupSearchCall {
    /// The words every match must hold, in the order the Model wrote them.
    pub terms: Vec<String>,
    /// How many matches to return.
    pub limit: usize,
}

/// The most items one `library_search` call returns.
pub const MAX_LIBRARY_RESULTS: usize = 20;

/// The items one `library_search` call returns when it names no limit.
pub const DEFAULT_LIBRARY_RESULTS: usize = 10;

/// The Library items one `library_search` call looks through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryKind {
    /// Files and Pages.
    All,
    /// Files only.
    File,
    /// Pages only.
    Page,
}

/// What one `library_search` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibrarySearchCall {
    /// The text a File name or Page title must hold, trimmed; empty lists
    /// the recent items instead.
    pub query: String,
    /// Which kinds of items to return.
    pub kind: LibraryKind,
    /// How many items to return.
    pub limit: usize,
}

/// What one `canvas_edit` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanvasEditCall {
    /// The Canvas revision the Model read.
    pub expected_revision: u64,
    /// The exact text to replace, when the edit changes one occurrence.
    pub old_text: Option<String>,
    /// Its replacement, or the whole Canvas when `old_text` is absent.
    pub new_text: String,
}

/// What one `load_tools` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadToolsCall {
    /// The exact catalog, model-facing, or built-in names to load, in request order.
    pub tools: Vec<String>,
    /// A keyword search over group and server names, tool names, and descriptions.
    pub query: Option<String>,
}

/// What one `read_history` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadHistoryCall {
    /// A window of the conversation's original Messages.
    Window {
        /// The cursor to center the window on.
        around_seq: Option<Seq>,
        /// The cursor every Message stays newer than.
        after_seq: Option<Seq>,
        /// The cursor every Message stays older than.
        before_seq: Option<Seq>,
        /// One Group Thread to read, when the call names it.
        thread: Option<Id>,
        /// How many Messages to return.
        limit: usize,
    },
    /// The original result of one tool call this Run made.
    Result {
        /// The tool-call identifier.
        call: String,
        /// The bytes to skip.
        offset: usize,
        /// The bytes to return.
        limit: usize,
    },
}

/// What one plan tool call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanCall {
    /// The whole list; an empty list clears the plan.
    pub entries: Vec<PlanEntry>,
}

/// The text the Model reads for one plan write.
///
/// The plan's list is what the record keeps; the answer is derived from it the
/// same way every time, so a replay returns the result the Model read first.
#[must_use]
pub fn plan_output(entries: &[PlanEntry]) -> String {
    if entries.is_empty() {
        return "Plan cleared.".to_owned();
    }
    let done = entries
        .iter()
        .filter(|entry| entry.state == PlanState::Done)
        .count();

    format!("Plan updated: {done} of {} done.", entries.len())
}

/// A tool call the Space serves without its Computer running it as a plain
/// action: it reads what the Space holds, or runs a script it delivers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpaceCall {
    /// Lists the Computers this Run may act on.
    ListComputers,
    /// Copies one file between two Computers.
    TransferFile(TransferFileCall),
    /// Loads the body of a skill the Bot has.
    Skill {
        /// The skill's name.
        name: String,
        /// One exact reference file name, when reading a reference instead.
        reference: Option<String>,
    },
    /// Loads the schemas of tools the Model names, or searches the catalog.
    LoadTools(LoadToolsCall),
    /// Hands the next stage in the current Thread to another Bot.
    HandoffToBot {
        /// The target Bot's id or exact Group Bot name.
        to: String,
        /// The instruction it receives.
        text: String,
    },
    /// A Board operation.
    Task(TaskCall),
    /// Runs a skill's script on the Computer under the Bot's approvals.
    Script {
        skill: String,
        script: String,
        arguments: Vec<String>,
    },
    /// Runs an ordered batch of screen actions on the Computer.
    ScreenAct(ScreenBatch),
    /// Runs an ordered batch of Local application actions on the Computer.
    AppAct(AppBatch),
    /// Runs an ordered batch of Hosted browser actions against the latest
    /// browser snapshot.
    BrowserAct(BrowserBatch),
    /// Blindly types a Vault secret field into a Local Computer app control.
    AppTypeSecret {
        /// The control ref from the latest `app_snapshot`.
        target: String,
        /// The Vault entry name.
        entry: String,
        /// The optional secret field key; defaults to the entry's sole secret.
        field: Option<String>,
    },
    /// Asks the User to take control of the Bot's screen, for a sign-in or a
    /// decision only they can make.
    Takeover {
        /// What the User should do, in one sentence.
        reason: String,
    },
    /// Calls a tool an MCP server gives the Bot, under its approvals.
    Mcp {
        /// The name the Model sees; the Space resolves the server and the
        /// tool's original name before it calls anything.
        name: String,
        /// The arguments the server receives.
        arguments: serde_json::Value,
    },
    /// Operates on an Automation in the record.
    StandingWork(StandingWorkCall),
    /// Manages the acting User's Bots and Groups.
    SpaceManagement(SpaceManagementCall),
    /// Presents a navigation-only action bar in the conversation.
    PresentAction(ActionCardInput),
    /// Presents a declarative presentational Card in the conversation.
    PresentCard(ViewCardInput),
    /// Reads the whitelisted Bot template source for the acting owner.
    BotTemplateInspect,
    /// Validates, scans, and stages a Bot template draft Card.
    BotTemplateStage {
        /// The `BotTemplate` object the Bot assembled.
        template: serde_json::Value,
        /// How many note entries stayed out of the template.
        excluded_notes: u32,
        /// How many installed Space plugins stayed out of the template.
        excluded_plugins: u32,
    },
}

/// One step inside a `screen_act` batch.
///
/// Ordinary actions map straight to a [`ScreenCommand`]; `TypeSecret` names a
/// Vault entry and optional field key so the Space resolves and types the
/// unsealed secret without ever recording plaintext.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenStep {
    /// A plain screen command.
    Command(ScreenCommand),
    /// Blindly type one secret field of a permitted Vault entry.
    TypeSecret {
        /// The Vault entry name.
        entry: String,
        /// The optional secret field key; defaults to the entry's sole secret.
        field: Option<String>,
    },
}

impl ScreenStep {
    /// Whether this step sends keyboard or pointer input.
    #[must_use]
    pub fn is_input(&self) -> bool {
        match self {
            Self::Command(command) => command.is_input(),
            Self::TypeSecret { .. } => true,
        }
    }
}

/// The screen actions one `screen_act` call runs, in order.
///
/// The Space runs them one at a time against the Bot's screen and records the
/// whole batch as one Action. A batch that asks for a trailing picture leaves
/// one screenshot to run after the last action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenBatch {
    /// The actions, in the order the Model wrote them.
    pub commands: Vec<ScreenStep>,
    /// Whether the Space takes a fresh picture after the last action.
    pub observe: bool,
}

/// One step inside an `app_act` batch.
///
/// An ordinary accessibility or input action maps to one
/// [`neha::computer::AppAction`]; `TypeSecret` names a Vault entry and optional
/// field key so the Space resolves and blindly types the secret without ever
/// recording plaintext.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppStep {
    /// A normalized application action.
    Command(neha::computer::AppAction),
    /// Blindly type one secret field of a permitted Vault entry into an
    /// observed element target.
    TypeSecret {
        /// The element ref from the latest `app_observe`.
        target: String,
        /// The Vault entry name.
        entry: String,
        /// The optional secret field key; defaults to the entry's sole secret.
        field: Option<String>,
    },
}

impl AppStep {
    /// Whether this step sends keyboard or pointer input.
    #[must_use]
    pub fn is_input(&self) -> bool {
        match self {
            Self::Command(action) => !matches!(action, neha::computer::AppAction::Wait { .. }),
            Self::TypeSecret { .. } => true,
        }
    }

    /// Whether this step blindly types a Vault secret.
    #[must_use]
    pub fn is_type_secret(&self) -> bool {
        matches!(self, Self::TypeSecret { .. })
    }
}

/// The application actions one `app_act` call runs, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppBatch {
    /// The application reference from `app_windows`, when the call names one.
    pub app: Option<String>,
    /// The window id from `app_windows`, when the call names one.
    pub window: Option<String>,
    /// The ordered steps the Space runs one at a time.
    pub steps: Vec<AppStep>,
    /// Whether the Space appends a fresh `app_observe` text result after every
    /// step succeeds.
    pub observe: bool,
}

/// One step inside a `browser_act` batch.
///
/// Ordinary actions map straight to a [`neha::computer::BrowserAction`];
/// `FillSecret` names a Vault entry and optional field key so the Space
/// resolves and fills the secret without ever recording plaintext.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserStep {
    /// A plain browser action.
    Action(neha::computer::BrowserAction),
    /// Blindly fill one secret field of a permitted Vault entry.
    FillSecret {
        /// The control ref from the latest browser snapshot.
        target: String,
        /// The Vault entry name.
        entry: String,
        /// The optional secret field key; defaults to the entry's sole secret.
        field: Option<String>,
    },
}

impl BrowserStep {
    /// Whether this step sends input or changes the page.
    #[must_use]
    pub fn is_input(&self) -> bool {
        true
    }

    /// The readable action kind, as a stopped batch reports it.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Action(neha::computer::BrowserAction::Click { .. }) => "click",
            Self::Action(neha::computer::BrowserAction::Fill { .. }) => "fill",
            Self::Action(neha::computer::BrowserAction::Type { .. }) => "type",
            Self::Action(neha::computer::BrowserAction::Select { .. }) => "select",
            Self::Action(neha::computer::BrowserAction::Press { .. }) => "press",
            Self::Action(neha::computer::BrowserAction::Scroll { .. }) => "scroll",
            Self::Action(neha::computer::BrowserAction::Upload { .. }) => "upload",
            Self::Action(neha::computer::BrowserAction::FillSecret { .. }) => "fill_secret",
            Self::Action(neha::computer::BrowserAction::SwitchTab { .. }) => "switch_tab",
            Self::Action(neha::computer::BrowserAction::Back) => "back",
            Self::FillSecret { .. } => "fill_secret",
        }
    }
}

/// The browser actions one `browser_act` call runs, in order.
///
/// The Space resolves every secret step before it runs and records the whole
/// batch as one Action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserBatch {
    /// The steps, in the order the Model wrote them.
    pub actions: Vec<BrowserStep>,
}

/// One `transfer_file` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferFileCall {
    /// The source Computer, or the Home Computer when absent.
    pub from_computer: Option<String>,
    /// The source path.
    pub from_path: String,
    /// The destination Computer, or the Home Computer when absent.
    pub to_computer: Option<String>,
    /// The destination path.
    pub to_path: String,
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
        /// [`Call::bind_call_id`] before the Space serves the call.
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

/// What one Standing Work tool call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StandingWorkCall {
    /// Creates Standing Work for the acting User.
    Create {
        /// Its short display name.
        name: String,
        /// The structured schedule or Watcher.
        when: neha::record::StandingTrigger,
        /// The instruction a normal run receives.
        prompt: String,
    },
    /// Lists the Standing Work this caller may manage.
    List,
    /// Changes a Standing Work.
    Update(neha::record::StandingWorkUpdate),
    /// Pauses a Standing Work.
    Pause {
        /// The Standing Work.
        work: Id,
    },
    /// Removes a Standing Work.
    Remove {
        /// The Standing Work.
        work: Id,
    },
    /// Runs one occurrence now.
    Run {
        /// The Standing Work.
        work: Id,
    },
}

/// Parses the arguments of a `skill` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillArguments {
    name: String,
    #[serde(default)]
    reference: Option<String>,
}

/// Parses the arguments of a `run_skill_script` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptArguments {
    skill: String,
    script: String,
    #[serde(default)]
    arguments: Vec<String>,
    /// Optional live-progress intent phrase; accepted and dropped on parse.
    #[serde(default)]
    summary: Option<String>,
}

/// Parses the arguments of a `request_takeover` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TakeoverArguments {
    reason: String,
}

/// The arguments of a `transfer_file` call.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct TransferFileArguments {
    #[serde(default)]
    from_computer: Option<String>,
    from_path: String,
    #[serde(default)]
    to_computer: Option<String>,
    to_path: String,
}

/// Parses the arguments of a `handoff_to_bot` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandoffToBotArguments {
    to: String,
    text: String,
}

/// The largest target a `handoff_to_bot` call names, in bytes.
const MAX_HANDOFF_TO_BYTES: usize = 200;

/// The largest instruction a `handoff_to_bot` call carries, in bytes.
const MAX_HANDOFF_TEXT_BYTES: usize = 8_000;

/// Parses the arguments of a `subagent_spawn` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubagentSpawnArguments {
    title: String,
    prompt: String,
}

/// Parses the arguments of a `subagent_list` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubagentListArguments {
    #[serde(default)]
    subagent: Option<Id>,
}

/// Parses the arguments of a `subagent_stop` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubagentStopArguments {
    subagent: Id,
}

/// Parses the arguments of a `subagent_send` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubagentSendArguments {
    subagent: Id,
    message: String,
}

/// Parses the arguments of a `task_create` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskCreateArguments {
    text: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    needs: Vec<Id>,
    #[serde(default)]
    assignee: Option<Id>,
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
struct TaskPlanArguments {
    tasks: Vec<PlannedTask>,
}

/// Parses the arguments of a `task_release` or `task_fail` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskArguments {
    task: Id,
    #[serde(default)]
    reason: Option<String>,
}

/// Parses the arguments of an `automation_create` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StandingWorkCreateArguments {
    name: String,
    when: neha::record::StandingTrigger,
    prompt: String,
}

/// Parses the arguments of a Standing Work call that names one item.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StandingWorkArguments {
    work: Id,
}

/// Parses the arguments of an `ask_user` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QuestionArguments {
    text: String,
    #[serde(default)]
    options: Option<Vec<String>>,
    #[serde(default)]
    detail: Option<String>,
}

/// Parses the arguments of a `process_start` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessStartArguments {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    pty: bool,
    #[serde(default)]
    wait_ms: Option<u64>,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    notify_on_exit: Option<bool>,
    #[serde(default)]
    watch_idle_secs: Option<u32>,
    #[serde(default)]
    watch_max_secs: Option<u32>,
}

/// Parses the arguments of a `process_read` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessReadArguments {
    session_id: String,
    #[serde(default)]
    stdout_cursor: Option<u64>,
    #[serde(default)]
    stderr_cursor: Option<u64>,
    #[serde(default)]
    wait_ms: Option<u64>,
    #[serde(default)]
    wait_for_exit: bool,
    #[serde(default)]
    view: Option<String>,
    #[serde(default)]
    watch_idle_secs: Option<u32>,
}

/// Parses the arguments of a `process_write` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessWriteArguments {
    session_id: String,
    #[serde(default)]
    input: Option<String>,
    #[serde(default)]
    signal: Option<neha::computer::ProcessSignal>,
    #[serde(default)]
    watch_idle_secs: Option<u32>,
}

/// Parses the arguments of a `process_stop` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessStopArguments {
    session_id: String,
}

/// The largest script call: a skill name, a script name, and 64 arguments of
/// 4 KiB each fit well under this.
const MAX_SCRIPT_CALL_BYTES: usize = 300 * 1024;

/// Turns one raw tool call into what it asks for.
pub fn parse(name: &str, arguments: &str) -> Result<Call, String> {
    // The optional target Computer is read by the Space before it parses the
    // call as the action the Computer receives.
    let stripped = offers_computer_parameter(name).then(|| without_computer(arguments));
    let arguments = stripped.as_deref().unwrap_or(arguments);
    match name {
        LIST_COMPUTERS => Ok(Call::Space(SpaceCall::ListComputers)),
        PRESENT_ACTION => present_action::parse(arguments)
            .map(|input| Call::Space(SpaceCall::PresentAction(input))),
        PRESENT_CARD => {
            present_card::parse(arguments).map(|input| Call::Space(SpaceCall::PresentCard(input)))
        }
        BOT_TEMPLATE_INSPECT | BOT_TEMPLATE_STAGE => {
            parse_bot_template_tool(name, arguments).map(|call| {
                Call::Space(match call {
                    BotTemplateToolCall::Inspect => SpaceCall::BotTemplateInspect,
                    BotTemplateToolCall::Stage {
                        template,
                        excluded_notes,
                        excluded_plugins,
                    } => SpaceCall::BotTemplateStage {
                        template,
                        excluded_notes,
                        excluded_plugins,
                    },
                })
            })
        }
        TRANSFER_FILE => {
            let arguments: TransferFileArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            if arguments.from_path.trim().is_empty() || arguments.to_path.trim().is_empty() {
                return Err("transfer_file names a source and a destination path".to_owned());
            }
            Ok(Call::Space(SpaceCall::TransferFile(TransferFileCall {
                from_computer: arguments.from_computer,
                from_path: arguments.from_path,
                to_computer: arguments.to_computer,
                to_path: arguments.to_path,
            })))
        }
        _ if is_space_management(name) => space_management::parse(name, arguments)
            .map(|call| Call::Space(SpaceCall::SpaceManagement(call))),
        SKILL => {
            let arguments: SkillArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::Skill {
                name: arguments.name,
                reference: arguments.reference,
            }))
        }
        _ if is_load_tools(name) => Ok(Call::Space(SpaceCall::LoadTools(load_tools_arguments(
            arguments,
        )?))),
        RUN_SKILL_SCRIPT => {
            if arguments.len() > MAX_SCRIPT_CALL_BYTES {
                return Err(format!(
                    "the script call is larger than {MAX_SCRIPT_CALL_BYTES} bytes"
                ));
            }
            let arguments: ScriptArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            // `summary` only describes the call for live progress.
            let _ = arguments.summary;
            if arguments.arguments.len() > 64 {
                return Err("a script takes at most 64 arguments".to_owned());
            }
            Ok(Call::Space(SpaceCall::Script {
                skill: arguments.skill,
                script: arguments.script,
                arguments: arguments.arguments,
            }))
        }
        REQUEST_TAKEOVER => {
            let arguments: TakeoverArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let reason = arguments.reason.trim().to_owned();
            if reason.is_empty() {
                return Err("the takeover request says what the User should do".to_owned());
            }
            if reason.len() > neha::record::MAX_TAKEOVER_TEXT_BYTES {
                return Err(format!(
                    "the takeover request is larger than {} bytes",
                    neha::record::MAX_TAKEOVER_TEXT_BYTES
                ));
            }
            Ok(Call::Space(SpaceCall::Takeover { reason }))
        }
        ASK_USER => {
            let arguments: QuestionArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let input = QuestionInput {
                text: arguments.text,
                options: arguments.options,
                detail: arguments.detail,
            };
            input.validate().map_err(|error| error.to_string())?;
            Ok(Call::Question(input))
        }
        HANDOFF_TO_BOT => {
            let arguments: HandoffToBotArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let to = arguments.to.trim().to_owned();
            if to.is_empty() {
                return Err("handoff_to_bot needs a Bot id or name".to_owned());
            }
            if to.len() > MAX_HANDOFF_TO_BYTES {
                return Err(format!(
                    "the handoff target is larger than {MAX_HANDOFF_TO_BYTES} bytes"
                ));
            }
            if arguments.text.trim().is_empty() {
                return Err("handoff_to_bot needs text".to_owned());
            }
            if arguments.text.len() > MAX_HANDOFF_TEXT_BYTES {
                return Err(format!(
                    "the handoff instruction is larger than {MAX_HANDOFF_TEXT_BYTES} bytes"
                ));
            }
            Ok(Call::Space(SpaceCall::HandoffToBot {
                to,
                text: arguments.text,
            }))
        }
        TASK_CREATE => {
            let arguments: TaskCreateArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            if arguments.text.trim().is_empty() {
                return Err("task_create needs text".to_owned());
            }
            Ok(Call::Space(SpaceCall::Task(TaskCall::Create {
                text: arguments.text,
                tags: arguments.tags,
                needs: arguments.needs,
                assignee: arguments.assignee,
            })))
        }
        TASK_PLAN => {
            let arguments: TaskPlanArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::Task(TaskCall::Plan {
                call: String::new(),
                tasks: arguments.tasks,
            })))
        }
        TASK_LIST => {
            serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::Task(TaskCall::List)))
        }
        TASK_RELEASE => {
            let arguments: TaskArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::Task(TaskCall::Release {
                task: arguments.task,
            })))
        }
        TASK_FAIL => {
            let arguments: TaskArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::Task(TaskCall::Fail {
                task: arguments.task,
                reason: arguments.reason,
            })))
        }
        AUTOMATION_CREATE => {
            let arguments: StandingWorkCreateArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::StandingWork(
                StandingWorkCall::Create {
                    name: arguments.name,
                    when: arguments.when,
                    prompt: arguments.prompt,
                },
            )))
        }
        AUTOMATION_LIST => {
            serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::StandingWork(StandingWorkCall::List)))
        }
        AUTOMATION_UPDATE => {
            let arguments = serde_json::from_str::<neha::record::StandingWorkUpdate>(arguments)
                .map_err(|error| error.to_string())?;
            arguments.validate().map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::StandingWork(
                StandingWorkCall::Update(arguments),
            )))
        }
        AUTOMATION_PAUSE | AUTOMATION_DELETE | AUTOMATION_RUN => {
            let arguments: StandingWorkArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let call = match name {
                AUTOMATION_PAUSE => StandingWorkCall::Pause {
                    work: arguments.work,
                },
                AUTOMATION_DELETE => StandingWorkCall::Remove {
                    work: arguments.work,
                },
                _ => StandingWorkCall::Run {
                    work: arguments.work,
                },
            };
            Ok(Call::Space(SpaceCall::StandingWork(call)))
        }
        _ if name.starts_with("mcp__") => {
            let arguments: serde_json::Value =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::Mcp {
                name: name.to_owned(),
                arguments,
            }))
        }
        SUBAGENT_SPAWN => {
            let arguments: SubagentSpawnArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let title = arguments.title.trim().to_owned();
            if title.is_empty() {
                return Err("subagent_spawn needs a title".to_owned());
            }
            if title.len() > MAX_SUBAGENT_TITLE_BYTES {
                return Err(format!(
                    "a Subagent title is at most {MAX_SUBAGENT_TITLE_BYTES} bytes"
                ));
            }
            if arguments.prompt.trim().is_empty() {
                return Err("subagent_spawn needs a prompt".to_owned());
            }
            if arguments.prompt.len() > MAX_SUBAGENT_PROMPT_BYTES {
                return Err(format!(
                    "a Subagent prompt is at most {MAX_SUBAGENT_PROMPT_BYTES} bytes"
                ));
            }
            Ok(Call::Subagent(SubagentCall::Spawn {
                title,
                prompt: arguments.prompt,
            }))
        }
        SUBAGENT_LIST => {
            let arguments: SubagentListArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Subagent(SubagentCall::List {
                subagent: arguments.subagent,
            }))
        }
        SUBAGENT_STOP => {
            let arguments: SubagentStopArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Subagent(SubagentCall::Stop {
                subagent: arguments.subagent,
            }))
        }
        SUBAGENT_SEND => {
            let arguments: SubagentSendArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            if arguments.message.trim().is_empty() {
                return Err("subagent_send needs a message".to_owned());
            }
            if arguments.message.len() > MAX_SUBAGENT_PROMPT_BYTES {
                return Err(format!(
                    "a Subagent message is at most {MAX_SUBAGENT_PROMPT_BYTES} bytes"
                ));
            }
            Ok(Call::Subagent(SubagentCall::Send {
                subagent: arguments.subagent,
                message: arguments.message,
            }))
        }
        REMEMBER => Ok(Call::Memory(remember(arguments)?)),
        FORGET => Ok(Call::Memory(forget(arguments)?)),
        LIST_MEMORIES => Ok(Call::Memory(list(arguments)?)),
        SEARCH_HISTORY => Ok(Call::Memory(search_history(arguments)?)),
        READ_HISTORY => Ok(Call::Memory(read_history(arguments)?)),
        GROUP_READ => Ok(Call::Memory(group_read(arguments)?)),
        GROUP_SEARCH => Ok(Call::Memory(group_search(arguments)?)),
        LIBRARY_SEARCH => Ok(Call::Memory(library_search(arguments)?)),
        CANVAS_READ => {
            serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Memory(MemoryCall::CanvasRead))
        }
        CANVAS_EDIT => Ok(Call::Memory(canvas_edit(arguments)?)),
        PLAN => Ok(Call::Plan(plan(arguments)?)),
        SCREEN_ACT => Ok(Call::Space(SpaceCall::ScreenAct(screen_batch(arguments)?))),
        APP_ACT => Ok(Call::Space(SpaceCall::AppAct(apps::app_batch(arguments)?))),
        BROWSER_ACT => {
            browser::batch(arguments).map(|batch| Call::Space(SpaceCall::BrowserAct(batch)))
        }
        APP_TYPE_SECRET => Ok(Call::Space(apps::secret_call(arguments)?)),
        REQUEST_CREDENTIAL | LIST_CREDENTIALS | DELETE_CREDENTIAL => {
            vault(name, arguments).map(Call::Vault)
        }
        PROCESS_START | PROCESS_READ | PROCESS_WRITE | PROCESS_STOP | PROCESS_LIST => {
            process_call(name, arguments).map(Call::Process)
        }
        _ => action(name, arguments).map(Call::Computer),
    }
}

/// Turns the arguments of a `load_tools` call into what it asks for.
///
/// The Model names exact catalog or model-facing names, or a keyword query,
/// or both. Names are trimmed and bounded here, before the Space resolves
/// them, so a malformed call fails on the step that made it.
fn load_tools_arguments(arguments: &str) -> Result<LoadToolsCall, String> {
    let value: serde_json::Value =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let object = value
        .as_object()
        .ok_or_else(|| "load_tools takes an object".to_owned())?;
    if let Some(unknown) = object
        .keys()
        .find(|key| !matches!(key.as_str(), "tools" | "query"))
    {
        return Err(format!("load_tools does not take {unknown:?}"));
    }
    let tools = match object.get("tools") {
        None => Vec::new(),
        Some(serde_json::Value::Array(items)) => {
            if items.is_empty() {
                return Err("load_tools names at least one tool".to_owned());
            }
            if items.len() > MAX_LOAD_TOOLS {
                return Err(format!(
                    "load_tools loads at most {MAX_LOAD_TOOLS} tools in one call"
                ));
            }
            let mut tools = Vec::with_capacity(items.len());
            for item in items {
                let name = item
                    .as_str()
                    .ok_or_else(|| "a load_tools name must be a string".to_owned())?;
                if name.chars().count() > MAX_LOAD_CHARS {
                    return Err(format!(
                        "a tool name is at most {MAX_LOAD_CHARS} characters"
                    ));
                }
                let name = name.trim();
                if name.is_empty() {
                    return Err("a load_tools name is empty".to_owned());
                }
                tools.push(name.to_owned());
            }
            tools
        }
        Some(_) => return Err("load_tools `tools` must be an array of strings".to_owned()),
    };
    let query = match object.get("query") {
        None => None,
        Some(serde_json::Value::String(query)) => {
            if query.is_empty() {
                return Err("a load_tools query is empty".to_owned());
            }
            if query.chars().count() > MAX_LOAD_CHARS {
                return Err(format!(
                    "a tool query is at most {MAX_LOAD_CHARS} characters"
                ));
            }
            let query = query.trim();
            (!query.is_empty()).then(|| query.to_owned())
        }
        Some(_) => return Err("load_tools `query` must be a string".to_owned()),
    };
    if tools.is_empty() && query.is_none() {
        return Err("load_tools needs at least one tool name or a query".to_owned());
    }

    Ok(LoadToolsCall { tools, query })
}

/// Turns one raw Vault tool call into what it asks for.
///
/// The Space parses a recorded Vault call again with this, so the arguments
/// the record kept are read by the rules the first run used.
pub fn vault(name: &str, arguments: &str) -> Result<VaultCall, String> {
    match name {
        REQUEST_CREDENTIAL => {
            let arguments: RequestCredentialArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            if arguments.name.is_none() && !arguments.ephemeral_only {
                return Err(
                    "request_credential needs a name unless ephemeral_only is true".to_owned(),
                );
            }
            Ok(VaultCall::Request {
                label: arguments.label,
                purpose: arguments.purpose,
                kind: arguments.kind,
                name: arguments.name,
                replace: arguments.replace,
                ephemeral_only: arguments.ephemeral_only,
                template: arguments.template,
                schema: arguments.schema,
                defaults: arguments.defaults,
            })
        }
        LIST_CREDENTIALS => {
            serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
            Ok(VaultCall::List)
        }
        DELETE_CREDENTIAL => {
            let arguments: DeleteCredentialArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(VaultCall::Delete {
                name: arguments.name,
            })
        }
        _ => Err(format!("there is no Vault tool named {name}")),
    }
}

/// Turns one managed process tool's arguments into the call it asks for.
///
/// Bounds are checked here, on the step that made the call, so a malformed
/// request never reaches a Computer: a wait over the cap is clamped to it, and
/// a write either delivers text or one signal.
fn process_call(name: &str, arguments: &str) -> Result<neha::computer::ProcessCall, String> {
    let session = |session_id: String| check_process_session(&session_id);
    match name {
        PROCESS_START => {
            let arguments: ProcessStartArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            if arguments.command.trim().is_empty() {
                return Err("process_start needs a command".to_owned());
            }
            if arguments.command.len() > MAX_COMMAND_BYTES {
                return Err(format!(
                    "the command is larger than {MAX_COMMAND_BYTES} bytes"
                ));
            }
            let cwd = match arguments.cwd {
                Some(cwd) => {
                    if cwd.trim().is_empty() {
                        return Err("process_start cwd must not be empty".to_owned());
                    }
                    if cwd.len() > MAX_PATH_BYTES {
                        return Err(format!("cwd is larger than {MAX_PATH_BYTES} bytes"));
                    }
                    if cwd.contains('\0') {
                        return Err("cwd must not contain NUL bytes".to_owned());
                    }
                    Some(cwd)
                }
                None => None,
            };
            let label = clean_process_label(arguments.label);
            // A watch or an exit notice belongs to a background session: a
            // Run-bound start ends with its Run and has no Conversation to
            // wake. Refusing the combination keeps a typo from being silently
            // swallowed, or from turning into an owner-checked `Some(0)` the
            // daemon would read as "disarm".
            if !arguments.background
                && (arguments.watch_idle_secs.is_some()
                    || arguments.watch_max_secs.is_some()
                    || arguments.notify_on_exit == Some(true))
            {
                return Err(
                    "a silence watch or notify_on_exit belongs to a background process_start; set background to true or drop them"
                        .to_owned(),
                );
            }
            // Zero disarms an armed watch on a read or a write; a start has
            // none, so the schema's lower bound is enforced rather than
            // clamped into a watch the caller did not ask for.
            let watch = arguments
                .watch_idle_secs
                .map(process_start_watch_idle)
                .transpose()?;
            let watch_max = match (watch, arguments.watch_max_secs) {
                (Some(_), Some(secs)) => {
                    Some(secs.clamp(MIN_PROCESS_WATCH_MAX_SECS, MAX_PROCESS_WATCH_MAX_SECS))
                }
                (Some(_), None) => Some(DEFAULT_PROCESS_WATCH_MAX_SECS),
                // An upper bound without a window would silently do nothing.
                (None, Some(_)) => {
                    return Err("process_start watch_max_secs needs watch_idle_secs".to_owned());
                }
                (None, None) => None,
            };
            Ok(neha::computer::ProcessCall::Start {
                command: arguments.command,
                cwd,
                pty: arguments.pty,
                wait_ms: arguments
                    .wait_ms
                    .unwrap_or(1_000)
                    .min(MAX_PROCESS_START_WAIT_MS),
                background: arguments.background,
                label,
                notify_on_exit: arguments.background && arguments.notify_on_exit.unwrap_or(true),
                watch_idle_secs: watch,
                watch_max_secs: watch_max,
            })
        }
        PROCESS_READ => {
            let arguments: ProcessReadArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            session(arguments.session_id.clone())?;
            let view = parse_process_read_view(arguments.view.as_deref())?;
            if view == neha::computer::ProcessReadView::Screen
                && (arguments.stdout_cursor.unwrap_or(0) != 0
                    || arguments.stderr_cursor.unwrap_or(0) != 0
                    || arguments.wait_for_exit)
            {
                return Err(
                    "process_read with view `screen` names no cursors and does not wait for exit; \
                     use the stream view to read output by cursor"
                        .to_owned(),
                );
            }
            let watch = arguments.watch_idle_secs.map(process_watch_idle);
            Ok(neha::computer::ProcessCall::Read {
                session: arguments.session_id,
                stdout_cursor: arguments.stdout_cursor.unwrap_or(0),
                stderr_cursor: arguments.stderr_cursor.unwrap_or(0),
                wait_ms: arguments
                    .wait_ms
                    .unwrap_or(if watch.is_some() { 0 } else { 1_000 })
                    .min(MAX_PROCESS_WAIT_MS),
                wait_for_exit: arguments.wait_for_exit,
                view,
                watch_idle_secs: watch,
            })
        }
        PROCESS_WRITE => {
            let arguments: ProcessWriteArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            session(arguments.session_id.clone())?;
            // Zero disarms a watch; any positive request is held to the same
            // window a start can arm, so a re-arm never quietly widens it.
            let watch = arguments.watch_idle_secs.map(process_watch_idle);
            match (arguments.input, arguments.signal) {
                (Some(input), None) => {
                    if input.len() > MAX_PROCESS_INPUT_BYTES {
                        return Err(format!(
                            "one process_write delivers at most {MAX_PROCESS_INPUT_BYTES} bytes"
                        ));
                    }
                    Ok(neha::computer::ProcessCall::Write {
                        session: arguments.session_id,
                        input: Some(input),
                        signal: None,
                        watch_idle_secs: watch,
                    })
                }
                (None, Some(signal)) => Ok(neha::computer::ProcessCall::Write {
                    session: arguments.session_id,
                    input: None,
                    signal: Some(signal),
                    watch_idle_secs: watch,
                }),
                _ => Err(
                    "process_write delivers either `input` or one `signal`, not both or neither"
                        .to_owned(),
                ),
            }
        }
        PROCESS_STOP => {
            let arguments: ProcessStopArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            session(arguments.session_id.clone())?;
            Ok(neha::computer::ProcessCall::Stop {
                session: arguments.session_id,
            })
        }
        PROCESS_LIST => {
            serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
            Ok(neha::computer::ProcessCall::List)
        }
        _ => Err(format!("{name} is not a managed process tool")),
    }
}

/// Holds one requested watch window to its allowed range.
///
/// Zero is the explicit disarm on a read or a write, so it passes through;
/// every positive value is clamped into the one window a start can arm, which
/// keeps a re-arm from quietly widening what the tool documents.
fn process_watch_idle(secs: u32) -> u32 {
    if secs == 0 {
        0
    } else {
        secs.clamp(MIN_PROCESS_WATCH_IDLE_SECS, MAX_PROCESS_WATCH_IDLE_SECS)
    }
}

/// Holds one start's watch window to the schema's exact bounds.
///
/// A start arms the first watch rather than replacing one, so `0` has no
/// meaning to spend here: the tool refuses it instead of quietly starting a
/// process with no watch the caller asked for.
fn process_start_watch_idle(secs: u32) -> Result<u32, String> {
    if (MIN_PROCESS_WATCH_IDLE_SECS..=MAX_PROCESS_WATCH_IDLE_SECS).contains(&secs) {
        Ok(secs)
    } else {
        Err(format!(
            "process_start watch_idle_secs is {MIN_PROCESS_WATCH_IDLE_SECS}..={MAX_PROCESS_WATCH_IDLE_SECS}, not {secs}"
        ))
    }
}

fn parse_process_read_view(view: Option<&str>) -> Result<neha::computer::ProcessReadView, String> {
    match view.map(str::trim) {
        None | Some("" | "stream") => Ok(neha::computer::ProcessReadView::Stream),
        Some("screen") => Ok(neha::computer::ProcessReadView::Screen),
        Some(other) => Err(format!(
            "process_read view is `stream` or `screen`, not `{other}`"
        )),
    }
}

/// Cleans the label a background process shows the User.
///
/// A label is display text, so control and bidi formatting characters are
/// removed instead of escaped: a String may not smuggle a direction change
/// into the User's process list. An empty result means "no label", and the
/// Space falls back to the command summary.
fn clean_process_label(label: Option<String>) -> Option<String> {
    let label = label?;
    let cleaned: String = label
        .trim()
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(
                    character,
                    '\u{061c}'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{2028}'
                        | '\u{2029}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
        .take(MAX_PROCESS_LABEL_CHARS)
        .collect();
    Some(cleaned).filter(|cleaned| !cleaned.is_empty())
}

/// Refuses a session id a Computer could not name.
fn check_process_session(session: &str) -> Result<(), String> {
    if session.trim().is_empty() {
        return Err("the call names no session".to_owned());
    }
    if session.len() > MAX_PROCESS_SESSION_BYTES {
        return Err(format!(
            "a session id is at most {MAX_PROCESS_SESSION_BYTES} bytes"
        ));
    }
    Ok(())
}

/// Turns one raw tool call into a Computer action.
pub fn action(name: &str, arguments: &str) -> Result<Action, String> {
    // The optional `computer` argument selects a target before dispatch; it is
    // not part of the action the target Computer receives. A tool that does not
    // take it keeps refusing the extra key.
    let arguments = if offers_computer_parameter(name) {
        without_computer(arguments)
    } else {
        std::borrow::Cow::Borrowed(arguments)
    };
    let arguments = arguments.as_ref();
    if APP_NAMES.contains(&name) || LEGACY_APP_NAMES.contains(&name) {
        return apps::action(name, arguments);
    }
    match name {
        SHELL => {
            let arguments: ShellArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            // `summary` only describes the call for live progress.
            let _ = arguments.summary;
            if arguments.command.trim().is_empty() {
                return Err("the shell tool needs a command".to_owned());
            }
            if arguments.command.len() > MAX_COMMAND_BYTES {
                return Err(format!(
                    "the command is larger than {MAX_COMMAND_BYTES} bytes"
                ));
            }
            Ok(Action::Shell {
                command: arguments.command,
            })
        }
        READ_FILE => {
            let arguments: PathArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            check_path(&arguments.path)?;
            Ok(Action::ReadFile {
                path: arguments.path,
            })
        }
        WRITE_FILE => {
            let arguments: WriteArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            check_path(&arguments.path)?;
            if arguments.content.len() > MAX_WRITE_BYTES {
                return Err(format!(
                    "the content is larger than {MAX_WRITE_BYTES} bytes"
                ));
            }
            if arguments.append {
                Ok(Action::AppendFile {
                    path: arguments.path,
                    content: arguments.content,
                })
            } else {
                Ok(Action::WriteFile {
                    path: arguments.path,
                    content: arguments.content,
                })
            }
        }
        LIST_FILES => {
            let arguments: PathArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            check_path(&arguments.path)?;
            Ok(Action::ListFiles {
                path: arguments.path,
            })
        }
        SCREENSHOT => {
            serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
            Ok(Action::Screen {
                command: ScreenCommand::Screenshot,
            })
        }
        SCREEN_ACT => Err("screen_act is a Space call, not a Computer action".to_owned()),
        BROWSER_ACT => Err("browser_act is a Space call, not a Computer action".to_owned()),
        BROWSER_NAVIGATE => browser::navigate_action(arguments),
        BROWSER_SNAPSHOT => browser::snapshot_action(arguments),
        _ => Err(format!("there is no tool named {name}")),
    }
}

/// Removes the target Computer from one Computer tool's arguments.
fn without_computer(arguments: &str) -> std::borrow::Cow<'_, str> {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return std::borrow::Cow::Borrowed(arguments);
    };
    let removed = value
        .as_object_mut()
        .is_some_and(|object| object.remove("computer").is_some());
    if removed {
        std::borrow::Cow::Owned(value.to_string())
    } else {
        std::borrow::Cow::Borrowed(arguments)
    }
}

/// Parses one `screen_act` call into the actions it runs in order.
///
/// Every action names its kind, and the fields that kind needs are checked
/// here: a refusal names the `actions[i]` entry the Model must fix.
fn screen_batch(arguments: &str) -> Result<ScreenBatch, String> {
    let arguments: ScreenActArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    // `summary` only describes the call for live progress.
    let _ = arguments.summary;
    let total = arguments.actions.len();
    if total == 0 {
        return Err("a screen_act call needs at least one action".to_owned());
    }
    if total > MAX_SCREEN_ACTIONS {
        return Err(format!(
            "a screen_act call runs at most {MAX_SCREEN_ACTIONS} actions, not {total}"
        ));
    }
    let mut commands = Vec::with_capacity(total);
    for (index, action) in arguments.actions.iter().enumerate() {
        let action: ScreenActionArguments = serde_json::from_value(action.clone())
            .map_err(|error| format!("actions[{index}]: {error}"))?;
        commands.push(screen_step(index, action)?);
    }

    Ok(ScreenBatch {
        commands,
        observe: arguments.observe.unwrap_or(true),
    })
}

/// Turns one action of a `screen_act` batch into the step it runs.
fn screen_step(index: usize, action: ScreenActionArguments) -> Result<ScreenStep, String> {
    let ScreenActionArguments {
        kind,
        x,
        y,
        start_x,
        start_y,
        end_x,
        end_y,
        text,
        entry,
        field,
        keys,
        direction,
        amount,
        ms,
    } = action;
    let name = kind.name();
    if matches!(kind, ScreenKind::TypeSecret) {
        let Some(entry) = entry else {
            return Err(format!("actions[{index}]: kind {name:?} needs entry"));
        };
        if entry.trim().is_empty() || entry.len() > neha::vault::MAX_NAME_BYTES {
            return Err(format!("actions[{index}]: invalid entry"));
        }
        if let Some(field) = &field
            && (field.trim().is_empty() || field.len() > neha::vault::MAX_FIELD_KEY_BYTES)
        {
            return Err(format!("actions[{index}]: invalid field"));
        }
        return Ok(ScreenStep::TypeSecret { entry, field });
    }
    let command = match kind {
        ScreenKind::LeftClick
        | ScreenKind::DoubleClick
        | ScreenKind::TripleClick
        | ScreenKind::RightClick
        | ScreenKind::MouseMove
        | ScreenKind::LeftMouseDown => {
            let (Some(x), Some(y)) = (x, y) else {
                return Err(format!("actions[{index}]: kind {name:?} needs x and y"));
            };
            ScreenCommand::Pointer {
                pointer: match kind {
                    ScreenKind::LeftClick => Pointer::Click {
                        x,
                        y,
                        button: 1,
                        count: 1,
                    },
                    ScreenKind::DoubleClick => Pointer::Click {
                        x,
                        y,
                        button: 1,
                        count: 2,
                    },
                    ScreenKind::TripleClick => Pointer::Click {
                        x,
                        y,
                        button: 1,
                        count: 3,
                    },
                    ScreenKind::RightClick => Pointer::Click {
                        x,
                        y,
                        button: 3,
                        count: 1,
                    },
                    ScreenKind::MouseMove => Pointer::Move { x, y },
                    _ => Pointer::Press { x, y, button: 1 },
                },
            }
        }
        ScreenKind::LeftClickDrag => {
            let (Some(start_x), Some(start_y), Some(end_x), Some(end_y)) =
                (start_x, start_y, end_x, end_y)
            else {
                return Err(format!(
                    "actions[{index}]: kind {name:?} needs start_x, start_y, end_x, and end_y"
                ));
            };
            ScreenCommand::Pointer {
                pointer: Pointer::Drag {
                    from: (start_x, start_y),
                    to: (end_x, end_y),
                },
            }
        }
        ScreenKind::LeftMouseUp => ScreenCommand::Pointer {
            pointer: Pointer::Release { button: 1 },
        },
        ScreenKind::Type => {
            let Some(text) = text else {
                return Err(format!("actions[{index}]: kind {name:?} needs text"));
            };
            if text.chars().count() > MAX_TYPE_CHARS {
                return Err(format!(
                    "actions[{index}]: the text is longer than {MAX_TYPE_CHARS} characters"
                ));
            }
            ScreenCommand::Type { text }
        }
        ScreenKind::Key => {
            let Some(keys) = keys else {
                return Err(format!("actions[{index}]: kind {name:?} needs keys"));
            };
            if keys.trim().is_empty() {
                return Err(format!("actions[{index}]: the key chord is empty"));
            }
            if keys.len() > MAX_KEY_CHARS {
                return Err(format!(
                    "actions[{index}]: the chord is longer than {MAX_KEY_CHARS} bytes"
                ));
            }
            ScreenCommand::Key { keys }
        }
        ScreenKind::Scroll => {
            let (Some(x), Some(y)) = (x, y) else {
                return Err(format!("actions[{index}]: kind {name:?} needs x and y"));
            };
            let Some(direction) = direction else {
                return Err(format!("actions[{index}]: kind {name:?} needs direction"));
            };
            let amount = amount.unwrap_or(1);
            if !(1..=MAX_SCROLL_AMOUNT).contains(&amount) {
                return Err(format!(
                    "actions[{index}]: the amount is between 1 and {MAX_SCROLL_AMOUNT}"
                ));
            }
            let (delta, dx) = match direction {
                ScrollDirection::Down => (amount as i32, 0),
                ScrollDirection::Up => (-(amount as i32), 0),
                ScrollDirection::Right => (0, amount as i32),
                ScrollDirection::Left => (0, -(amount as i32)),
            };
            ScreenCommand::Pointer {
                pointer: Pointer::Scroll { x, y, delta, dx },
            }
        }
        ScreenKind::CursorPosition => ScreenCommand::CursorPosition,
        ScreenKind::TypeSecret => unreachable!("handled before command match"),
        ScreenKind::Wait => {
            let Some(ms) = ms else {
                return Err(format!("actions[{index}]: kind {name:?} needs ms"));
            };
            if ms == 0 || ms > MAX_WAIT_MS {
                return Err(format!(
                    "actions[{index}]: the wait is between 1 and {MAX_WAIT_MS} ms"
                ));
            }
            ScreenCommand::Wait { ms }
        }
    };

    Ok(ScreenStep::Command(command))
}

/// Turns one raw `remember` call into what it asks for.
fn remember(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: RememberArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let text = arguments.text.trim();
    if text.is_empty() {
        return Err("the remember tool needs text".to_owned());
    }
    Ok(MemoryCall::Remember {
        kind: arguments.kind,
        scope: arguments.scope,
        text: text.to_owned(),
        replaces: arguments.replaces,
    })
}

/// Turns one raw `forget` call into what it asks for.
fn forget(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: ForgetArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let text = arguments
        .text
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    if arguments.ids.is_empty() && text.is_none() {
        return Err("the forget tool needs ids or text".to_owned());
    }
    Ok(MemoryCall::Forget {
        ids: arguments.ids,
        text,
    })
}

/// Turns one raw `list_memories` call into what it asks for.
fn list(arguments: &str) -> Result<MemoryCall, String> {
    serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
    Ok(MemoryCall::List)
}

/// Turns one raw `search_history` call into what it asks for.
fn search_history(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: SearchHistoryArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    // The byte limit and NUL check judge the query as the Model wrote it:
    // trimming must not let an oversized query through.
    let terms = match &arguments.query {
        Some(query) => {
            if query.contains('\0') {
                return Err("a history search cannot contain NUL".to_owned());
            }
            if query.len() > MAX_HISTORY_QUERY_BYTES {
                return Err(format!(
                    "a history search looks for at most {MAX_HISTORY_QUERY_BYTES} bytes"
                ));
            }
            let query = query.trim();
            if query.is_empty() {
                Vec::new()
            } else {
                history_terms(query)?
            }
        }
        None => Vec::new(),
    };
    let since = arguments
        .since
        .as_deref()
        .map(|since| parse_history_bound(since, false, "since"))
        .transpose()?;
    let until = arguments
        .until
        .as_deref()
        .map(|until| parse_history_bound(until, true, "until"))
        .transpose()?;
    if let (Some(since), Some(until)) = (since, until)
        && until < since
    {
        return Err("the time range ends before it starts".to_owned());
    }
    let before_seq = arguments
        .before_seq
        .map(|seq| history_cursor(seq, "before_seq"))
        .transpose()?;
    let limit = arguments.limit.unwrap_or(10);
    if !(1..=20).contains(&limit) {
        return Err("search_history returns 1 to 20 matches".to_owned());
    }

    Ok(MemoryCall::SearchHistory(SearchHistoryCall {
        terms,
        thread: arguments.thread,
        author: arguments.author,
        since,
        until,
        before_seq,
        limit,
    }))
}

/// Splits one `search_history` query into the words every match must hold.
fn history_terms(query: &str) -> Result<Vec<String>, String> {
    // The count uses the fold the search uses, so two forms of one word spend
    // one slot rather than passing the limit on a case variant.
    let mut folded: Vec<String> = Vec::new();
    let mut terms: Vec<String> = Vec::new();
    for word in query.split_whitespace() {
        let key = neha::search::fold_search_text(word);
        if folded.contains(&key) {
            continue;
        }
        folded.push(key);
        terms.push(word.to_owned());
    }
    if folded.len() > MAX_HISTORY_TERMS {
        return Err(format!(
            "a history search matches at most {MAX_HISTORY_TERMS} words"
        ));
    }

    Ok(terms)
}

/// Parses one history time bound, naming the field in the refusal.
fn parse_history_bound(text: &str, end: bool, field: &str) -> Result<Timestamp, String> {
    Timestamp::parse_history_bound(text, end)
        .ok_or_else(|| format!("{field} must be an RFC 3339 time or a YYYY-MM-DD date"))
}

/// Parses one positive Message cursor, naming the field in the refusal.
fn history_cursor(value: i64, field: &str) -> Result<Seq, String> {
    if value < 1 {
        return Err(format!("{field} must be at least 1"));
    }

    Seq::from_i64(value).ok_or_else(|| format!("{field} is outside the record's range"))
}

/// Turns one raw `read_history` call into what it asks for.
fn read_history(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: ReadHistoryArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let window = arguments.around_seq.is_some()
        || arguments.after_seq.is_some()
        || arguments.before_seq.is_some()
        || arguments.thread.is_some();
    let Some(call) = arguments.call_id else {
        if arguments.offset.is_some() {
            return Err("offset applies only to a recorded tool result".to_owned());
        }
        if arguments.around_seq.is_some()
            && (arguments.after_seq.is_some() || arguments.before_seq.is_some())
        {
            return Err("around_seq cannot be combined with after_seq or before_seq".to_owned());
        }
        let around_seq = arguments
            .around_seq
            .map(|seq| history_cursor(seq, "around_seq"))
            .transpose()?;
        let after_seq = arguments
            .after_seq
            .map(|seq| history_cursor(seq, "after_seq"))
            .transpose()?;
        let before_seq = arguments
            .before_seq
            .map(|seq| history_cursor(seq, "before_seq"))
            .transpose()?;
        if let (Some(after), Some(before)) = (after_seq, before_seq)
            && after >= before
        {
            return Err("after_seq must be older than before_seq".to_owned());
        }
        let limit = arguments.limit.unwrap_or(DEFAULT_HISTORY_MESSAGES);
        if !(1..=MAX_HISTORY_MESSAGES).contains(&limit) {
            return Err(format!(
                "read_history reads 1 to {MAX_HISTORY_MESSAGES} Messages"
            ));
        }

        return Ok(MemoryCall::ReadHistory(ReadHistoryCall::Window {
            around_seq,
            after_seq,
            before_seq,
            thread: arguments.thread,
            limit,
        }));
    };
    if call.contains('\0') {
        return Err("a call_id cannot contain NUL".to_owned());
    }
    if call.len() > MAX_HISTORY_CALL_ID_BYTES {
        return Err(format!(
            "a call_id is at most {MAX_HISTORY_CALL_ID_BYTES} bytes"
        ));
    }
    let call = call.trim().to_owned();
    if call.is_empty() {
        return Err("read_history needs a non-empty call_id".to_owned());
    }
    if window {
        return Err(
            "read_history reads either a recorded tool result or Messages, not both".to_owned(),
        );
    }
    let limit = arguments.limit.unwrap_or(DEFAULT_HISTORY_RESULT_BYTES);
    if !(1..=MAX_HISTORY_RESULT_BYTES).contains(&limit) {
        return Err(format!(
            "read_history reads 1 to {MAX_HISTORY_RESULT_BYTES} bytes of a result"
        ));
    }

    Ok(MemoryCall::ReadHistory(ReadHistoryCall::Result {
        call,
        offset: arguments.offset.unwrap_or(0),
        limit,
    }))
}

/// Turns one raw `group_read` call into what it asks for.
fn group_read(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: GroupReadArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let before = arguments
        .before
        .map(|seq| history_cursor(seq, "before"))
        .transpose()?;
    let (default, max) = match arguments.thread {
        Some(_) => (DEFAULT_GROUP_MESSAGES, MAX_GROUP_MESSAGES),
        None => (DEFAULT_GROUP_THREADS, MAX_GROUP_THREADS),
    };
    let limit = arguments.limit.unwrap_or(default);
    if !(1..=max).contains(&limit) {
        let noun = if arguments.thread.is_some() {
            "Messages"
        } else {
            "Threads"
        };
        return Err(format!("group_read reads 1 to {max} {noun}"));
    }

    Ok(MemoryCall::GroupRead(GroupReadCall {
        thread: arguments.thread,
        limit,
        before,
    }))
}

/// Turns one raw `group_search` call into what it asks for.
fn group_search(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: GroupSearchArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    // The byte limit and NUL check judge the query as the Model wrote it:
    // trimming must not let an oversized query through.
    if arguments.query.contains('\0') {
        return Err("a Group search cannot contain NUL".to_owned());
    }
    if arguments.query.len() > MAX_HISTORY_QUERY_BYTES {
        return Err(format!(
            "a Group search looks for at most {MAX_HISTORY_QUERY_BYTES} bytes"
        ));
    }
    let query = arguments.query.trim();
    if query.is_empty() {
        return Err("group_search needs a query".to_owned());
    }
    let terms = history_terms(query)?;
    let limit = arguments.limit.unwrap_or(DEFAULT_GROUP_MATCHES);
    if !(1..=MAX_GROUP_MATCHES).contains(&limit) {
        return Err(format!(
            "group_search returns 1 to {MAX_GROUP_MATCHES} matches"
        ));
    }

    Ok(MemoryCall::GroupSearch(GroupSearchCall { terms, limit }))
}

/// Turns one raw `library_search` call into what it asks for.
fn library_search(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: LibrarySearchArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    // The byte limit and NUL check judge the query as the Model wrote it:
    // trimming must not let an oversized query through.
    let query = match &arguments.query {
        Some(query) => {
            if query.contains('\0') {
                return Err("a library search cannot contain NUL".to_owned());
            }
            if query.len() > MAX_HISTORY_QUERY_BYTES {
                return Err(format!(
                    "a library search looks for at most {MAX_HISTORY_QUERY_BYTES} bytes"
                ));
            }
            query.trim().to_owned()
        }
        None => String::new(),
    };
    let limit = arguments.limit.unwrap_or(DEFAULT_LIBRARY_RESULTS);
    if !(1..=MAX_LIBRARY_RESULTS).contains(&limit) {
        return Err(format!(
            "library_search returns 1 to {MAX_LIBRARY_RESULTS} items"
        ));
    }

    Ok(MemoryCall::LibrarySearch(LibrarySearchCall {
        query,
        kind: arguments.kind.unwrap_or(LibraryKind::All),
        limit,
    }))
}

/// Turns one raw `canvas_edit` call into what it asks for.
fn canvas_edit(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: CanvasEditArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    // The old text is matched byte for byte, so an empty one could never name
    // one occurrence; the call must omit it to write the whole Canvas.
    if arguments.old_text.as_deref() == Some("") {
        return Err(
            "canvas_edit needs non-empty old_text; omit it to write the whole Canvas".to_owned(),
        );
    }
    if arguments.new_text.contains('\0') {
        return Err("canvas_edit refuses new_text that contains NUL".to_owned());
    }
    if arguments.new_text.len() > MAX_GROUP_CANVAS_BYTES {
        return Err(format!(
            "canvas_edit accepts new_text of at most {MAX_GROUP_CANVAS_BYTES} bytes"
        ));
    }

    Ok(MemoryCall::CanvasEdit(CanvasEditCall {
        expected_revision: arguments.expected_revision,
        old_text: arguments.old_text,
        new_text: arguments.new_text,
    }))
}

/// Turns one raw `plan` call into the whole list it writes.
fn plan(arguments: &str) -> Result<PlanCall, String> {
    Ok(PlanCall {
        entries: neha::tool::parse_plan_arguments(arguments)?,
    })
}

fn check_path(path: &str) -> Result<(), String> {
    if path.len() > MAX_PATH_BYTES {
        return Err(format!("the path is larger than {MAX_PATH_BYTES} bytes"));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShellArguments {
    command: String,
    /// Optional live-progress intent phrase; accepted and dropped before the
    /// action reaches the Computer.
    #[serde(default)]
    summary: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArguments {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArguments {
    path: String,
    content: String,
    #[serde(default)]
    append: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RememberArguments {
    kind: MemoryKind,
    /// The scope a recorded call names; omitted, the conversation decides.
    #[serde(default)]
    scope: Option<MemoryScope>,
    text: String,
    #[serde(default)]
    replaces: Vec<Id>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ForgetArguments {
    #[serde(default)]
    ids: Vec<Id>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchHistoryArguments {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    thread: Option<Id>,
    #[serde(default)]
    author: Option<HistoryAuthor>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    before_seq: Option<i64>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadHistoryArguments {
    #[serde(default)]
    around_seq: Option<i64>,
    #[serde(default)]
    after_seq: Option<i64>,
    #[serde(default)]
    before_seq: Option<i64>,
    #[serde(default)]
    thread: Option<Id>,
    #[serde(default)]
    call_id: Option<String>,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupReadArguments {
    #[serde(default)]
    thread: Option<Id>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    before: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupSearchArguments {
    query: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LibrarySearchArguments {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    kind: Option<LibraryKind>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CanvasEditArguments {
    expected_revision: u64,
    #[serde(default)]
    old_text: Option<String>,
    new_text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArguments {}

fn default_vault_kind() -> VaultKind {
    VaultKind::Secret
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestCredentialArguments {
    label: String,
    purpose: String,
    #[serde(default = "default_vault_kind")]
    kind: VaultKind,
    name: Option<String>,
    #[serde(default)]
    replace: bool,
    #[serde(default)]
    ephemeral_only: bool,
    template: Option<VaultTemplate>,
    schema: Option<VaultSchema>,
    defaults: Option<BTreeMap<String, serde_json::Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteCredentialArguments {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenActArguments {
    actions: Vec<serde_json::Value>,
    observe: Option<bool>,
    /// Optional live-progress intent phrase; accepted and dropped before the
    /// batch reaches the Space.
    #[serde(default)]
    summary: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenActionArguments {
    kind: ScreenKind,
    x: Option<u32>,
    y: Option<u32>,
    start_x: Option<u32>,
    start_y: Option<u32>,
    end_x: Option<u32>,
    end_y: Option<u32>,
    text: Option<String>,
    entry: Option<String>,
    field: Option<String>,
    keys: Option<String>,
    direction: Option<ScrollDirection>,
    amount: Option<u32>,
    ms: Option<u64>,
}

/// One kind of action a `screen_act` batch runs.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ScreenKind {
    LeftClick,
    DoubleClick,
    TripleClick,
    RightClick,
    MouseMove,
    LeftClickDrag,
    LeftMouseDown,
    LeftMouseUp,
    Type,
    TypeSecret,
    Key,
    Scroll,
    CursorPosition,
    Wait,
}

impl ScreenKind {
    /// The kind's wire name, as the schema and a refusal spell it.
    fn name(self) -> &'static str {
        match self {
            Self::LeftClick => "left_click",
            Self::DoubleClick => "double_click",
            Self::TripleClick => "triple_click",
            Self::RightClick => "right_click",
            Self::MouseMove => "mouse_move",
            Self::LeftClickDrag => "left_click_drag",
            Self::LeftMouseDown => "left_mouse_down",
            Self::LeftMouseUp => "left_mouse_up",
            Self::Type => "type",
            Self::TypeSecret => "type_secret",
            Self::Key => "key",
            Self::Scroll => "scroll",
            Self::CursorPosition => "cursor_position",
            Self::Wait => "wait",
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use neha::computer::Action;
    use neha::computer::{Pointer, ScreenCommand};
    use neha::id::Id;
    use neha::memory::{MemoryKind, MemoryScope};
    use neha::record::{MAX_PLAN_ENTRIES, MAX_PLAN_TITLE_BYTES};
    use neha::seq::Seq;
    use neha::vault::{VaultFieldSpec, VaultKind, VaultSchema, VaultTemplate, VaultVariable};

    use super::{
        APP_NAMES, ASK_USER, AUTOMATION_CREATE, AUTOMATION_DELETE, AUTOMATION_LIST,
        AUTOMATION_PAUSE, AUTOMATION_RUN, AUTOMATION_UPDATE, BOT_TEMPLATE_INSPECT,
        BOT_TEMPLATE_STAGE, BROWSER_NAMES, CANVAS_EDIT, CANVAS_READ, CREDENTIAL_NAMES, Call,
        CanvasEditCall, DEFAULT_GROUP_MESSAGES, DEFAULT_GROUP_THREADS, DELETE_CREDENTIAL,
        GROUP_READ, GROUP_SEARCH, GroupReadCall, GroupSearchCall, HANDOFF_TO_BOT, HistoryAuthor,
        LIST_COMPUTERS, LIST_CREDENTIALS, LIST_FILES, LOAD_TOOLS, ListedCredential, LoadToolsCall,
        MAX_BROWSER_ACTIONS, MAX_GROUP_CANVAS_BYTES, MAX_GROUP_MATCHES, MAX_GROUP_MESSAGES,
        MAX_GROUP_THREADS, MAX_PROCESS_INPUT_BYTES, MAX_PROCESS_LABEL_CHARS, MAX_PROCESS_WAIT_MS,
        MAX_PROCESS_WATCH_IDLE_SECS, MAX_WAIT_MS, MIN_PROCESS_WATCH_IDLE_SECS, MemoryCall, NAMES,
        PROCESS_LIST, PROCESS_NAMES, PROCESS_READ, PROCESS_START, PROCESS_STOP, PROCESS_WRITE,
        PlanCall, PlanEntry, PlanState, READ_FILE, READ_HISTORY, RECORD_NAMES, REQUEST_CREDENTIAL,
        REQUEST_TAKEOVER, RUN_SKILL_SCRIPT, ReadHistoryCall, SCREEN_ACT, SCREEN_NAMES, SCREENSHOT,
        SEARCH_HISTORY, SHELL, SKILL, ScreenBatch, SearchHistoryCall, SpaceCall, StandingWorkCall,
        TASK_CREATE, TASK_FAIL, TASK_LIST, TASK_PLAN, TASK_RELEASE, TRANSFER_FILE, VaultCall,
        WRITE_FILE, action, automation_specs, bot_template_specs, granted_output, is_automation,
        is_bot_template, is_builtin, is_computer, is_credential, is_load_tools, is_memory, is_plan,
        is_present_action, is_present_card, is_question, is_screen, is_space_management,
        is_takeover, list_output, load_tools_spec, multi_computer_specs, observes_screen,
        observes_screen_result, parse, plan_output, present_action_spec, request_output,
        screen_specs, space_management_specs, specs, takeover_spec, vault,
    };

    #[test]
    fn every_builtin_name_is_a_declared_tool() {
        let mut declared: Vec<String> = specs().into_iter().map(|spec| spec.name).collect();
        declared.extend(automation_specs().into_iter().map(|spec| spec.name));
        declared.extend(space_management_specs().into_iter().map(|spec| spec.name));
        declared.extend(screen_specs().into_iter().map(|spec| spec.name));
        declared.extend(super::browser_specs().into_iter().map(|spec| spec.name));
        declared.extend(super::app_specs().into_iter().map(|spec| spec.name));
        declared.extend(std::iter::once(load_tools_spec()).map(|spec| spec.name));
        declared.extend(multi_computer_specs().into_iter().map(|spec| spec.name));
        declared.extend(std::iter::once(present_action_spec()).map(|spec| spec.name));
        declared.extend(bot_template_specs().into_iter().map(|spec| spec.name));
        assert_eq!(declared, NAMES, "every built-in tool has a schema");
        // The Bot template tools are offered only to an eligible Run, never
        // in the default vocabulary every Bot receives.
        for spec in bot_template_specs() {
            assert!(
                !specs().iter().any(|offered| offered.name == spec.name),
                "{} stays out of the default tool list",
                spec.name
            );
        }

        for name in NAMES {
            assert!(is_builtin(name), "{name} is a built-in tool");
        }
        assert!(!is_builtin("reed_file"), "a misspelt tool is not one");
        assert!(
            !is_builtin("mcp__server__tool"),
            "a server's tool is not built in"
        );
        assert!(!is_builtin(""), "an empty name is not a tool");
    }

    #[test]
    fn the_remember_schema_lets_the_conversation_choose_its_scope() {
        let spec = specs()
            .into_iter()
            .find(|spec| spec.name == super::REMEMBER)
            .expect("the remember tool schema");
        assert!(
            spec.parameters["properties"].get("scope").is_none(),
            "the Model does not choose the scope: {spec:?}"
        );
        assert_eq!(
            spec.parameters["required"],
            serde_json::json!(["kind", "text"])
        );
    }

    #[test]
    fn only_computer_tools_take_a_lasting_rule() {
        for name in NAMES {
            let kinds = [
                is_computer(name),
                is_memory(name),
                is_plan(name),
                is_credential(name),
                is_question(name),
                is_automation(name),
                is_space_management(name),
                is_present_action(name),
                is_present_card(name),
                is_bot_template(name),
                is_load_tools(name),
                matches!(
                    name,
                    SKILL
                        | RUN_SKILL_SCRIPT
                        | HANDOFF_TO_BOT
                        | TASK_CREATE
                        | TASK_PLAN
                        | TASK_LIST
                        | TASK_RELEASE
                        | TASK_FAIL
                        | LIST_COMPUTERS
                        | TRANSFER_FILE
                ),
            ];
            assert_eq!(
                kinds.into_iter().filter(|kind| *kind).count(),
                1,
                "{name} is exactly one kind of tool"
            );
        }
        assert!(is_memory("remember"));
        assert!(is_memory("forget"));
        assert!(is_memory("list_memories"));
        assert!(is_memory(CANVAS_READ), "a Canvas read is a Record call");
        assert!(is_memory(CANVAS_EDIT), "a Canvas edit is a Record call");
        assert!(is_plan("plan"));
        assert!(is_computer("shell"));
        assert!(
            is_computer("screenshot"),
            "a screen tool is a Computer tool"
        );
        assert!(is_computer(SCREEN_ACT), "a screen tool is a Computer tool");
        assert!(is_screen(SCREEN_ACT));
        assert!(!is_screen("shell"), "a file tool is not a screen tool");
        assert!(!is_screen("plan"), "a record tool is not a screen tool");
        assert!(!is_computer("remember"), "a rule never names a memory tool");
        assert!(!is_memory("skill"), "a skill is not a memory tool");
        assert!(!is_memory("plan"), "a plan is not a memory tool");
        assert!(!is_computer("plan"), "a rule never names the plan tool");
        assert_eq!(SCREEN_NAMES.len(), 2);
        for name in SCREEN_NAMES {
            assert!(is_screen(name), "{name} works the screen");
            assert!(is_computer(name), "{name} is a Computer action");
        }
        for name in BROWSER_NAMES {
            assert!(is_screen(name), "{name} works the screen");
            assert!(is_computer(name), "{name} is a Computer action");
        }
    }

    #[test]
    fn load_tools_takes_exact_names_or_a_query() {
        let spec = load_tools_spec();
        assert_eq!(spec.name, LOAD_TOOLS);
        assert_eq!(spec.parameters["type"], "object");
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert!(
            spec.parameters.get("required").is_none(),
            "either field may carry the call"
        );
        let tools = &spec.parameters["properties"]["tools"];
        assert_eq!(tools["type"], "array");
        assert_eq!(tools["minItems"], 1);
        assert_eq!(tools["maxItems"], 16);
        assert_eq!(tools["items"]["type"], "string");
        assert_eq!(tools["items"]["minLength"], 1);
        assert_eq!(tools["items"]["maxLength"], 200);
        let query = &spec.parameters["properties"]["query"];
        assert_eq!(query["type"], "string");
        assert_eq!(query["minLength"], 1);
        assert_eq!(query["maxLength"], 200);

        assert_eq!(
            parse(
                LOAD_TOOLS,
                r#"{"tools":[" linear/list_issues ","mcp__linear__create_issue"]}"#,
            )
            .unwrap(),
            Call::Space(SpaceCall::LoadTools(LoadToolsCall {
                tools: vec![
                    "linear/list_issues".to_owned(),
                    "mcp__linear__create_issue".to_owned(),
                ],
                query: None,
            }))
        );
        assert_eq!(
            parse(LOAD_TOOLS, r#"{"query":"  list issues  "}"#).unwrap(),
            Call::Space(SpaceCall::LoadTools(LoadToolsCall {
                tools: Vec::new(),
                query: Some("list issues".to_owned()),
            }))
        );
        assert_eq!(
            parse(
                LOAD_TOOLS,
                r#"{"tools":["linear/list_issues"],"query":"issue"}"#,
            )
            .unwrap(),
            Call::Space(SpaceCall::LoadTools(LoadToolsCall {
                tools: vec!["linear/list_issues".to_owned()],
                query: Some("issue".to_owned()),
            }))
        );
        assert_eq!(
            parse(
                LOAD_TOOLS,
                r#"{"tools":["linear/list_issues"],"query":"   "}"#,
            )
            .unwrap(),
            Call::Space(SpaceCall::LoadTools(LoadToolsCall {
                tools: vec!["linear/list_issues".to_owned()],
                query: None,
            })),
            "a blank query is no query"
        );
        let sixteen = (0..16)
            .map(|index| format!("linear/tool_{index}"))
            .collect::<Vec<_>>();
        assert!(
            parse(
                LOAD_TOOLS,
                &serde_json::json!({"tools": sixteen}).to_string()
            )
            .is_ok(),
            "sixteen tools fit one call"
        );
        for arguments in [
            "{}".to_owned(),
            r#"{"query":"   "}"#.to_owned(),
            r#"{"tools":[]}"#.to_owned(),
            r#"{"tools":[""]}"#.to_owned(),
            r#"{"tools":["   "],"query":"search"}"#.to_owned(),
            r#"{"tools":["linear/list_issues"],"extra":1}"#.to_owned(),
            r#"{"query":null}"#.to_owned(),
            r#"{"tools":["linear/list_issues"],"query":null}"#.to_owned(),
            r#"{"tools":["linear/list_issues"],"query":""}"#.to_owned(),
            r#"{"tools":"linear/list_issues"}"#.to_owned(),
            r#"{"tools":[null]}"#.to_owned(),
            serde_json::json!({"tools": [format!(" {} ", "x".repeat(200))]}).to_string(),
            serde_json::json!({"tools": ["x".repeat(201)]}).to_string(),
            serde_json::json!({"query": "x".repeat(201)}).to_string(),
            serde_json::json!({"tools": (0..17).map(|index| format!("t{index}")).collect::<Vec<_>>()})
                .to_string(),
        ] {
            assert!(
                parse(LOAD_TOOLS, &arguments).is_err(),
                "the call is refused: {arguments}"
            );
        }

        assert_eq!(
            parse(LOAD_TOOLS, r#"{"query":"issues"}"#).unwrap(),
            Call::Space(SpaceCall::LoadTools(LoadToolsCall {
                tools: Vec::new(),
                query: Some("issues".to_owned()),
            }))
        );
        assert!(is_load_tools(LOAD_TOOLS));
        assert!(!is_load_tools("mcp__linear__list_issues"));
        assert!(!is_load_tools(""), "an empty name is not the loader");
        assert!(
            !is_computer(LOAD_TOOLS),
            "loading schemas runs nothing on the Computer"
        );
        assert!(is_builtin(LOAD_TOOLS), "the loader is a built-in tool");
        assert!(
            spec.description.len() < 300,
            "the loader description stays short: {}",
            spec.description.len()
        );
    }

    #[test]
    fn a_takeover_request_is_a_space_call_with_one_sentence() {
        let spec = takeover_spec();
        assert_eq!(spec.name, REQUEST_TAKEOVER);
        assert_eq!(spec.parameters["required"], serde_json::json!(["reason"]));
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert!(
            spec.description.contains("Not now continues"),
            "the description tells the Model what a decline does: {}",
            spec.description
        );
        assert!(
            spec.parameters["properties"]["reason"]["maxLength"]
                == serde_json::json!(neha::record::MAX_TAKEOVER_TEXT_BYTES)
        );

        assert_eq!(
            parse(REQUEST_TAKEOVER, r#"{"reason":"Sign in to the bank."}"#).unwrap(),
            Call::Space(SpaceCall::Takeover {
                reason: "Sign in to the bank.".to_owned(),
            })
        );
        // A request says what the User should do; blank and oversized text is
        // refused, and so is a field the schema does not declare.
        assert!(parse(REQUEST_TAKEOVER, r#"{"reason":"  "}"#).is_err());
        assert!(
            parse(
                REQUEST_TAKEOVER,
                &serde_json::json!({
                    "reason": "x".repeat(neha::record::MAX_TAKEOVER_TEXT_BYTES + 1),
                })
                .to_string()
            )
            .is_err()
        );
        assert!(parse(REQUEST_TAKEOVER, r#"{"reason":"Sign in.","extra":1}"#).is_err());
        assert!(parse(REQUEST_TAKEOVER, "{}").is_err());
        // It is not a Computer action, so no rule and no approval names it.
        assert!(!is_computer(REQUEST_TAKEOVER));
        assert!(!is_builtin(REQUEST_TAKEOVER));
        assert!(is_takeover(REQUEST_TAKEOVER));
    }

    #[test]
    fn an_ask_user_call_carries_its_question_input() {
        assert_eq!(
            parse(
                ASK_USER,
                r#"{"text":"Which environment?","options":["Staging","Production"],"detail":"Choose one."}"#,
            )
            .unwrap(),
            Call::Question(neha::record::QuestionInput {
                text: "Which environment?".to_owned(),
                options: Some(vec!["Staging".to_owned(), "Production".to_owned()]),
                detail: Some("Choose one.".to_owned()),
            })
        );
        for arguments in [
            r#"{"text":" "}"#,
            r#"{"text":"Pick","options":["one"]}"#,
            r#"{"text":"Pick","extra":true}"#,
        ] {
            assert!(parse(ASK_USER, arguments).is_err(), "{arguments}");
        }
    }

    #[test]
    fn the_credential_tools_are_their_own_kind() {
        for name in CREDENTIAL_NAMES {
            assert!(is_credential(name), "{name} is a credential tool");
            assert!(!is_computer(name), "{name} never runs on the Computer");
            assert!(!is_memory(name), "{name} is not a memory tool");
        }
        assert!(is_credential(REQUEST_CREDENTIAL));
        assert!(is_credential(LIST_CREDENTIALS));
        assert!(is_credential(DELETE_CREDENTIAL));
        assert!(!is_credential("plan"), "a plan is not a credential tool");
        assert!(
            !is_credential("remember"),
            "a memory is not a credential tool"
        );
        assert!(
            !is_credential("shell"),
            "a Computer tool is not a credential tool"
        );
        assert!(!is_credential(""), "an empty name is not a credential tool");
        assert!(is_question(ASK_USER));
        assert!(!is_computer(ASK_USER));
        assert!(is_bot_template(BOT_TEMPLATE_INSPECT));
        assert!(is_bot_template(BOT_TEMPLATE_STAGE));
        assert!(!is_bot_template(super::PRESENT_CARD));
    }

    #[test]
    fn bot_template_tools_parse_into_their_space_calls() {
        assert_eq!(
            parse(BOT_TEMPLATE_INSPECT, "{}").unwrap(),
            Call::Space(SpaceCall::BotTemplateInspect)
        );
        let template = serde_json::json!({"format": "neha-bot-template", "version": 1});
        assert_eq!(
            parse(
                BOT_TEMPLATE_STAGE,
                &serde_json::json!({
                    "template": template,
                    "excluded_notes": 4,
                    "excluded_plugins": 2,
                })
                .to_string()
            )
            .unwrap(),
            Call::Space(SpaceCall::BotTemplateStage {
                template,
                excluded_notes: 4,
                excluded_plugins: 2,
            })
        );
        assert!(parse(BOT_TEMPLATE_STAGE, "{}").is_err());
    }

    #[test]
    fn every_tool_has_a_strict_schema() {
        use super::{ShellTarget, specs_for};

        assert_eq!(specs().len(), 32);
        assert_eq!(super::automation_specs().len(), 6);
        assert_eq!(screen_specs().len(), 2);
        assert_eq!(super::browser_specs().len(), 3);
        let present = present_action_spec();
        assert_eq!(present.parameters["additionalProperties"], false);
        assert!(present.description.len() < 300, "{}", present.name);
        fn assert_arrays_define_items(name: &str, schema: &serde_json::Value) {
            match schema {
                serde_json::Value::Object(map) => {
                    if map.get("type").and_then(serde_json::Value::as_str) == Some("array") {
                        assert!(
                            map.contains_key("items"),
                            "{name}: array schema must define `items`: {schema}"
                        );
                    }
                    for value in map.values() {
                        assert_arrays_define_items(name, value);
                    }
                }
                serde_json::Value::Array(items) => {
                    for value in items {
                        assert_arrays_define_items(name, value);
                    }
                }
                _ => {}
            }
        }
        assert_arrays_define_items(&present.name, &present.parameters);
        let bot_templates = bot_template_specs();
        for target in [
            ShellTarget::Posix,
            ShellTarget::PowerShell,
            ShellTarget::Mixed,
        ] {
            let declared = specs_for(target);
            assert_eq!(declared.len(), 32);
            for spec in declared
                .iter()
                .chain(screen_specs().iter())
                .chain(super::browser_specs().iter())
                .chain(space_management_specs().iter())
                .chain(super::automation_specs().iter())
                .chain(bot_templates.iter())
            {
                assert_eq!(
                    spec.parameters["additionalProperties"], false,
                    "{}",
                    spec.name
                );
                let description_limit = if super::is_automation(&spec.name) {
                    500
                } else {
                    300
                };
                assert!(
                    spec.description.len() < description_limit,
                    "{}: {}",
                    spec.name,
                    spec.description.len()
                );
                assert_arrays_define_items(&spec.name, &spec.parameters);
            }
            let process_cost: usize = declared
                .iter()
                .filter(|spec| PROCESS_NAMES.contains(&spec.name.as_str()))
                .map(|spec| serde_json::to_string(spec).expect("serializes").len())
                .sum();
            assert!(
                process_cost <= 3_100,
                "process schemas for {target:?} cost {process_cost}"
            );
        }
        let powershell_shell = specs_for(ShellTarget::PowerShell)
            .into_iter()
            .find(|spec| spec.name == SHELL)
            .expect("shell spec");
        assert!(
            powershell_shell.description.contains("PowerShell")
                && !powershell_shell
                    .description
                    .contains("Run a POSIX shell command"),
            "{}",
            powershell_shell.description
        );
        let mixed_shell = specs_for(ShellTarget::Mixed)
            .into_iter()
            .find(|spec| spec.name == SHELL)
            .expect("shell spec");
        assert!(
            mixed_shell.description.contains("PowerShell")
                && mixed_shell.description.contains("POSIX sh"),
            "{}",
            mixed_shell.description
        );
    }

    #[test]
    fn the_wait_schema_uses_the_execution_limit_below_the_shell_timeout() {
        let batch = screen_specs()
            .into_iter()
            .find(|spec| spec.name == SCREEN_ACT)
            .expect("the screen_act schema");
        let wait = &batch.parameters["properties"]["actions"]["items"]["properties"];
        assert!(
            neha::computer::MAX_WAIT < neha::computer::DEFAULT_TIMEOUT,
            "a wait must finish before the Space's remote timeout grace starts"
        );
        assert_eq!(wait["ms"]["maximum"], serde_json::json!(MAX_WAIT_MS));
        assert_eq!(MAX_WAIT_MS, neha::computer::MAX_WAIT.as_millis() as u64);
        // Pin the advertised contract too: both sides drifting together must
        // still fail, because the documented limit and the description say 25.
        assert_eq!(
            MAX_WAIT_MS, 25_000,
            "the documented wait limit is 25 seconds"
        );
    }

    #[test]
    fn the_screenshot_tool_stays_a_computer_action() {
        assert_eq!(
            action("screenshot", "{}").unwrap(),
            Action::Screen {
                command: ScreenCommand::Screenshot,
            }
        );
        assert!(matches!(
            parse("screenshot", "{}").unwrap(),
            Call::Computer(_)
        ));
        assert!(action("screenshot", r#"{"x":1}"#).is_err());
        assert!(
            action(SCREEN_ACT, r#"{"actions":[]}"#).is_err(),
            "screen_act is a Space call the runtime serves"
        );
    }

    /// Parses a `screen_act` call that must be accepted, and keeps its batch.
    fn screen_batch(arguments: serde_json::Value) -> ScreenBatch {
        let Call::Space(SpaceCall::ScreenAct(batch)) =
            parse(SCREEN_ACT, &arguments.to_string()).expect("a screen_act call")
        else {
            panic!("a screen_act call is a Space call");
        };
        batch
    }

    #[test]
    fn a_screen_act_call_batches_screen_commands_in_order() {
        let batch = screen_batch(serde_json::json!({"actions": [
            {"kind": "left_click", "x": 10, "y": 20},
            {"kind": "double_click", "x": 1, "y": 2},
            {"kind": "triple_click", "x": 3, "y": 4},
            {"kind": "right_click", "x": 5, "y": 6},
            {"kind": "mouse_move", "x": 7, "y": 8},
            {"kind": "left_click_drag", "start_x": 1, "start_y": 2, "end_x": 3, "end_y": 4},
            {"kind": "left_mouse_down", "x": 9, "y": 10},
            {"kind": "left_mouse_up"},
            {"kind": "type", "text": "你好, world"},
            {"kind": "key", "keys": "ctrl+l"},
            {"kind": "scroll", "x": 5, "y": 6, "direction": "down", "amount": 3},
            {"kind": "cursor_position"},
            {"kind": "wait", "ms": 1500},
        ]}));
        assert!(batch.observe, "observe defaults to true");
        let click = |x, y, button, count| ScreenCommand::Pointer {
            pointer: Pointer::Click {
                x,
                y,
                button,
                count,
            },
        };
        assert_eq!(
            batch.commands,
            [
                click(10, 20, 1, 1),
                click(1, 2, 1, 2),
                click(3, 4, 1, 3),
                click(5, 6, 3, 1),
                ScreenCommand::Pointer {
                    pointer: Pointer::Move { x: 7, y: 8 },
                },
                ScreenCommand::Pointer {
                    pointer: Pointer::Drag {
                        from: (1, 2),
                        to: (3, 4),
                    },
                },
                ScreenCommand::Pointer {
                    pointer: Pointer::Press {
                        x: 9,
                        y: 10,
                        button: 1,
                    },
                },
                ScreenCommand::Pointer {
                    pointer: Pointer::Release { button: 1 },
                },
                ScreenCommand::Type {
                    text: "你好, world".to_owned(),
                },
                ScreenCommand::Key {
                    keys: "ctrl+l".to_owned(),
                },
                ScreenCommand::Pointer {
                    pointer: Pointer::Scroll {
                        x: 5,
                        y: 6,
                        delta: 3,
                        dx: 0,
                    },
                },
                ScreenCommand::CursorPosition,
                ScreenCommand::Wait { ms: 1500 },
            ]
            .into_iter()
            .map(super::ScreenStep::Command)
            .collect::<Vec<_>>()
        );

        // `observe: false` keeps the batch from taking a trailing picture.
        assert!(
            !screen_batch(serde_json::json!({
                "actions": [{"kind": "cursor_position"}],
                "observe": false,
            }))
            .observe
        );

        // A Hosted screen scrolls on both axes: the direction is the wheel's
        // sign, and the amount defaults to one step.
        let batch = screen_batch(serde_json::json!({"actions": [
            {"kind": "scroll", "x": 1, "y": 2, "direction": "up"},
            {"kind": "scroll", "x": 1, "y": 2, "direction": "down", "amount": 4},
            {"kind": "scroll", "x": 1, "y": 2, "direction": "left"},
            {"kind": "scroll", "x": 1, "y": 2, "direction": "right", "amount": 2},
        ]}));
        assert_eq!(
            batch.commands,
            [
                super::ScreenStep::Command(ScreenCommand::Pointer {
                    pointer: Pointer::Scroll {
                        x: 1,
                        y: 2,
                        delta: -1,
                        dx: 0,
                    },
                }),
                super::ScreenStep::Command(ScreenCommand::Pointer {
                    pointer: Pointer::Scroll {
                        x: 1,
                        y: 2,
                        delta: 4,
                        dx: 0,
                    },
                }),
                super::ScreenStep::Command(ScreenCommand::Pointer {
                    pointer: Pointer::Scroll {
                        x: 1,
                        y: 2,
                        delta: 0,
                        dx: -1,
                    },
                }),
                super::ScreenStep::Command(ScreenCommand::Pointer {
                    pointer: Pointer::Scroll {
                        x: 1,
                        y: 2,
                        delta: 0,
                        dx: 2,
                    },
                }),
            ]
        );

        let secret_batch = screen_batch(serde_json::json!({"actions": [
            {"kind": "type_secret", "entry": "amazon-login", "field": "password"},
            {"kind": "type_secret", "entry": "amazon-otp"},
            {"kind": "key", "keys": "Return"},
        ]}));
        assert_eq!(
            secret_batch.commands,
            [
                super::ScreenStep::TypeSecret {
                    entry: "amazon-login".to_owned(),
                    field: Some("password".to_owned()),
                },
                super::ScreenStep::TypeSecret {
                    entry: "amazon-otp".to_owned(),
                    field: None,
                },
                super::ScreenStep::Command(ScreenCommand::Key {
                    keys: "Return".to_owned(),
                }),
            ]
        );
        assert_eq!(
            parse(
                super::APP_TYPE_SECRET,
                r#"{"target":"w1:r2","entry":"amazon-login","field":"password"}"#
            )
            .unwrap(),
            Call::Space(SpaceCall::AppTypeSecret {
                target: "w1:r2".to_owned(),
                entry: "amazon-login".to_owned(),
                field: Some("password".to_owned()),
            })
        );
    }

    #[test]
    fn a_screen_act_call_refuses_bad_actions() {
        let error = |arguments: serde_json::Value| {
            parse(SCREEN_ACT, &arguments.to_string()).expect_err("a refused screen_act")
        };
        // A batch is not empty and does not exceed its bound.
        assert!(error(serde_json::json!({"actions": []})).contains("at least one"));
        let too_many = (0..=MAX_BROWSER_ACTIONS)
            .map(|_| serde_json::json!({"kind": "cursor_position"}))
            .collect::<Vec<_>>();
        assert_eq!(too_many.len(), 25);
        assert!(error(serde_json::json!({"actions": too_many})).contains("at most 24"));
        let at_limit = (0..MAX_BROWSER_ACTIONS)
            .map(|_| serde_json::json!({"kind": "cursor_position"}))
            .collect::<Vec<_>>();
        assert_eq!(
            screen_batch(serde_json::json!({"actions": at_limit}))
                .commands
                .len(),
            MAX_BROWSER_ACTIONS
        );
        assert!(
            error(serde_json::json!({"actions": [
                {"kind": "scroll", "x": 1, "y": 2, "direction": "sideways"}
            ]}))
            .contains("sideways")
        );

        // Each kind names the entry and field it needs.
        let missing = |action: serde_json::Value| {
            error(serde_json::json!({"actions": [
                {"kind": "cursor_position"},
                action,
            ]}))
        };
        assert_eq!(
            missing(serde_json::json!({"kind": "left_click", "y": 2})),
            r#"actions[1]: kind "left_click" needs x and y"#
        );
        assert!(
            missing(serde_json::json!({"kind": "left_click_drag", "start_x": 1, "start_y": 2, "end_x": 3}))
                .contains(r#"actions[1]: kind "left_click_drag" needs start_x, start_y, end_x, and end_y"#)
        );
        assert!(
            missing(serde_json::json!({"kind": "type"}))
                .contains(r#"actions[1]: kind "type" needs text"#)
        );
        assert!(
            missing(serde_json::json!({"kind": "key"}))
                .contains(r#"actions[1]: kind "key" needs keys"#)
        );
        assert!(
            missing(serde_json::json!({"kind": "scroll", "x": 1, "y": 2}))
                .contains(r#"actions[1]: kind "scroll" needs direction"#)
        );
        assert!(
            missing(serde_json::json!({"kind": "wait"}))
                .contains(r#"actions[1]: kind "wait" needs ms"#)
        );

        // Bounds are refused with the entry that broke them.
        for action in [
            serde_json::json!({"kind": "type", "text": "x".repeat(2001)}),
            serde_json::json!({"kind": "key", "keys": "  "}),
            serde_json::json!({"kind": "key", "keys": "a".repeat(65)}),
            serde_json::json!({"kind": "scroll", "x": 1, "y": 2, "direction": "down", "amount": 0}),
            serde_json::json!({"kind": "scroll", "x": 1, "y": 2, "direction": "down", "amount": 11}),
            serde_json::json!({"kind": "scroll", "x": 1, "y": 2, "direction": "sideways", "amount": 1}),
            serde_json::json!({"kind": "wait", "ms": 0}),
            serde_json::json!({"kind": "wait", "ms": MAX_WAIT_MS + 1}),
            serde_json::json!({"kind": "left_click", "x": -1, "y": 2}),
            serde_json::json!({"kind": "left_click", "x": 1.5, "y": 2}),
            serde_json::json!({"kind": "left_click", "x": 1, "y": 2, "surprise": true}),
            serde_json::json!({"kind": "jump", "x": 1, "y": 2}),
            serde_json::json!({"x": 1, "y": 2}),
        ] {
            assert!(
                error(serde_json::json!({"actions": [action]})).starts_with("actions[0]:"),
                "{action}"
            );
        }

        // The bound itself is accepted.
        let batch = screen_batch(serde_json::json!({"actions": [
            {"kind": "wait", "ms": MAX_WAIT_MS},
            {"kind": "scroll", "x": 1, "y": 2, "direction": "down", "amount": 10},
            {"kind": "type", "text": "x".repeat(2000)},
        ]}));
        assert_eq!(batch.commands.len(), 3);

        // The whole call keeps one strict schema: unknown top-level fields,
        // a missing batch, and a non-boolean observe are refused.
        for arguments in [
            serde_json::json!({}),
            serde_json::json!({"actions": [{"kind": "wait", "ms": 1}], "observe": "no"}),
            serde_json::json!({"actions": [{"kind": "wait", "ms": 1}], "extra": true}),
        ] {
            assert!(
                parse(SCREEN_ACT, &arguments.to_string()).is_err(),
                "{arguments}"
            );
        }
    }

    #[test]
    fn a_screen_act_schema_declares_the_batch_contract() {
        let spec = screen_specs()
            .into_iter()
            .find(|spec| spec.name == SCREEN_ACT)
            .expect("the screen_act schema");
        let actions = &spec.parameters["properties"]["actions"];
        assert_eq!(actions["type"], "array");
        assert_eq!(actions["minItems"], 1);
        assert_eq!(actions["maxItems"], 24);
        assert_eq!(actions["maxItems"], MAX_BROWSER_ACTIONS);
        assert_eq!(super::MAX_SCREEN_ACTIONS, 24);
        assert_eq!(actions["items"]["additionalProperties"], false);
        assert_eq!(
            actions["items"]["properties"]["kind"]["enum"],
            serde_json::json!([
                "left_click",
                "double_click",
                "triple_click",
                "right_click",
                "mouse_move",
                "left_click_drag",
                "left_mouse_down",
                "left_mouse_up",
                "type",
                "type_secret",
                "key",
                "scroll",
                "cursor_position",
                "wait",
            ])
        );
        assert_eq!(spec.parameters["properties"]["observe"]["type"], "boolean");
        assert_eq!(spec.parameters["required"], serde_json::json!(["actions"]));
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(
            actions["items"]["properties"]["direction"]["enum"],
            serde_json::json!(["up", "down", "left", "right"])
        );
    }

    #[test]
    fn a_screen_act_that_returns_a_picture_is_an_observation() {
        assert!(observes_screen(SCREENSHOT, true));
        assert!(!observes_screen(SCREENSHOT, false));
        assert!(observes_screen(SCREEN_ACT, true));
        assert!(
            !observes_screen(SCREEN_ACT, false),
            "a batch that returned no picture observed nothing"
        );
        assert!(observes_screen("app_snapshot", false));
        assert!(!observes_screen("type", false));
        assert!(observes_screen("browser_snapshot", false));
        assert!(observes_screen_result(
            "browser_snapshot",
            &serde_json::json!({}),
            false
        ));
        // An unchanged screenshot is still a fresh look at the screen.
        assert!(observes_screen_result(
            SCREENSHOT,
            &serde_json::json!({}),
            false
        ));
        assert!(observes_screen_result(
            SCREEN_ACT,
            &serde_json::json!({"actions": []}),
            false
        ));
        assert!(!observes_screen_result(
            SCREEN_ACT,
            &serde_json::json!({"actions": [], "observe": false}),
            false
        ));
        assert!(observes_screen_result(
            "app_act",
            &serde_json::json!({"actions": [], "observe": true}),
            false
        ));
        assert!(!observes_screen_result(
            "app_act",
            &serde_json::json!({"actions": [], "observe": false}),
            false
        ));
        assert!(!observes_screen_result(
            "app_act",
            &serde_json::json!({"actions": []}),
            false
        ));
        assert!(!observes_screen_result(
            "read_file",
            &serde_json::json!({}),
            true
        ));
    }

    #[test]
    fn the_skill_tools_become_space_calls() {
        assert_eq!(
            parse("skill", r#"{"name":"weekly-report"}"#).unwrap(),
            Call::Space(SpaceCall::Skill {
                name: "weekly-report".to_owned(),
                reference: None,
            })
        );
        assert_eq!(
            parse(
                "skill",
                r#"{"name":"weekly-report","reference":"guides/runbook.md"}"#
            )
            .unwrap(),
            Call::Space(SpaceCall::Skill {
                name: "weekly-report".to_owned(),
                reference: Some("guides/runbook.md".to_owned()),
            })
        );
        assert_eq!(
            parse(
                "run_skill_script",
                r#"{"skill":"weekly-report","script":"collect.sh","arguments":["q4"]}"#
            )
            .unwrap(),
            Call::Space(SpaceCall::Script {
                skill: "weekly-report".to_owned(),
                script: "collect.sh".to_owned(),
                arguments: vec!["q4".to_owned()],
            })
        );
        assert!(parse("skill", r#"{"name":1}"#).is_err());
        assert!(parse("run_skill_script", r#"{"skill":"x"}"#).is_err());
    }

    #[test]
    fn arguments_become_actions() {
        assert_eq!(
            action("shell", r#"{"command":"printf 42"}"#).unwrap(),
            Action::Shell {
                command: "printf 42".to_owned(),
            }
        );
        assert!(action("shell", r#"{"command":"x","surprise":true}"#).is_err());
        assert!(action("shell", "not json").is_err());
        assert!(action("unknown", "{}").is_err());
        let long = serde_json::json!({"path": "x".repeat(5000)});
        assert!(action("read_file", &long.to_string()).is_err());
    }

    #[test]
    fn only_broad_tools_advertise_an_optional_summary() {
        use super::{ShellTarget, specs_for};

        for target in [
            ShellTarget::Posix,
            ShellTarget::PowerShell,
            ShellTarget::Mixed,
        ] {
            for spec in specs_for(target)
                .into_iter()
                .chain(screen_specs())
                .chain(super::subagent_specs())
                .chain(multi_computer_specs())
                .chain(space_management_specs())
                .chain(super::app_specs())
                .chain(std::iter::once(load_tools_spec()))
                .chain(std::iter::once(takeover_spec()))
                .chain(std::iter::once(present_action_spec()))
            {
                let summary = spec.parameters["properties"].get("summary");
                assert_eq!(
                    summary.is_some(),
                    super::takes_summary(&spec.name),
                    "only broad tools advertise summary: {}",
                    spec.name
                );
                let Some(summary) = summary else {
                    continue;
                };
                assert_eq!(summary["type"], "string", "{}", spec.name);
                assert_eq!(summary["minLength"], 1, "{}", spec.name);
                assert_eq!(
                    summary["maxLength"],
                    super::MAX_SUMMARY_CHARS,
                    "{}",
                    spec.name
                );
                assert!(
                    !spec.parameters["required"]
                        .as_array()
                        .expect("a required list")
                        .iter()
                        .any(|field| field == "summary"),
                    "summary is optional: {}",
                    spec.name
                );
                assert_eq!(spec.parameters["additionalProperties"], false);
            }
        }
        assert_eq!(super::MAX_SUMMARY_CHARS, 80);

        let spec = |name: &str| {
            specs()
                .into_iter()
                .chain(screen_specs())
                .find(|spec| spec.name == name)
                .expect("a built-in schema")
        };
        assert_eq!(
            spec(SHELL).parameters["required"],
            serde_json::json!(["command"])
        );
        let shell = spec(SHELL);
        let summary = shell.parameters["properties"]["summary"]["description"]
            .as_str()
            .expect("the shell summary description");
        assert!(summary.contains("progress bar"), "{summary}");
        assert!(summary.contains("approval cards"), "{summary}");
        assert!(summary.contains("user's current language"), "{summary}");
        assert!(
            summary.contains("never include a raw command or secret"),
            "{summary}"
        );
        assert!(!summary.contains("2-8"), "{summary}");
        assert_eq!(
            spec(SCREEN_ACT).parameters["required"],
            serde_json::json!(["actions"])
        );
        assert_eq!(
            spec(RUN_SKILL_SCRIPT).parameters["required"],
            serde_json::json!(["skill", "script"])
        );
        let start = spec(PROCESS_START);
        assert!(
            start.parameters["properties"].get("summary").is_none(),
            "process_start reuses its label instead of a summary"
        );
        assert_eq!(
            start.parameters["properties"]["label"],
            serde_json::json!({"type": "string", "description": "Short intent phrase shown live on the user's progress bar, process list, and approval cards. Write it in the user's current language; never include a raw command or secret."})
        );
        assert_eq!(start.parameters["required"], serde_json::json!(["command"]));
    }

    #[test]
    fn a_summary_is_accepted_and_dropped_before_the_call() {
        let shell = serde_json::json!({"command": "printf 42"});
        let shell_call = parse(SHELL, &shell.to_string()).unwrap();
        assert_eq!(
            shell_call,
            Call::Computer(Action::Shell {
                command: "printf 42".to_owned(),
            })
        );
        for summary in [
            "运行构建".to_owned(),
            format!("{}\u{7}", "检查应用目录结构".repeat(20)),
        ] {
            let mut arguments = shell.clone();
            arguments["summary"] = serde_json::json!(summary);
            assert_eq!(
                parse(SHELL, &arguments.to_string()).unwrap(),
                shell_call,
                "shell drops summary {summary:?}"
            );
        }

        let batch = serde_json::json!({"actions": [{"kind": "cursor_position"}]});
        let batch_call = parse(SCREEN_ACT, &batch.to_string()).unwrap();
        let mut arguments = batch.clone();
        arguments["summary"] = serde_json::json!("查看当前画面");
        assert_eq!(
            parse(SCREEN_ACT, &arguments.to_string()).unwrap(),
            batch_call
        );

        let script = serde_json::json!({
            "skill": "weekly-report",
            "script": "collect.sh",
            "arguments": ["q4"],
        });
        let script_call = parse(RUN_SKILL_SCRIPT, &script.to_string()).unwrap();
        let mut arguments = script.clone();
        arguments["summary"] = serde_json::json!("汇总周报");
        assert_eq!(
            parse(RUN_SKILL_SCRIPT, &arguments.to_string()).unwrap(),
            script_call
        );

        // `summary` is the only new key: unknown fields still refuse the call.
        for (name, arguments) in [
            (SHELL, serde_json::json!({"command": "x", "surprise": true})),
            (
                SCREEN_ACT,
                serde_json::json!({
                    "actions": [{"kind": "cursor_position"}],
                    "surprise": true,
                }),
            ),
            (
                RUN_SKILL_SCRIPT,
                serde_json::json!({"skill": "a", "script": "b", "surprise": true}),
            ),
        ] {
            assert!(
                parse(name, &arguments.to_string()).is_err(),
                "{name} still rejects unknown fields"
            );
        }

        // An external MCP tool's own `summary` argument keeps flowing to its
        // server unchanged: only the three built-in broad tools are special.
        let mcp = serde_json::json!({"query": "issues", "summary": "server-owned"});
        assert_eq!(
            parse("mcp__server__tool", &mcp.to_string()).unwrap(),
            Call::Space(SpaceCall::Mcp {
                name: "mcp__server__tool".to_owned(),
                arguments: mcp,
            })
        );
    }

    #[test]
    fn takes_summary_marks_only_the_broad_builtin_tools() {
        for name in [SHELL, SCREEN_ACT, RUN_SKILL_SCRIPT] {
            assert!(super::takes_summary(name), "{name}");
        }
        for name in [
            PROCESS_START,
            LIST_FILES,
            super::REMEMBER,
            ASK_USER,
            SKILL,
            "mcp__server__tool",
            "",
        ] {
            assert!(!super::takes_summary(name), "{name}");
        }
    }

    #[test]
    fn a_remember_call_carries_its_entry() {
        let replaced = Id::new();
        let arguments = serde_json::json!({
            "kind": "rule",
            "scope": "owner",
            "text": "Keep the deploy notes current.",
            "replaces": [replaced],
        });
        assert_eq!(
            parse("remember", &arguments.to_string()).unwrap(),
            Call::Memory(MemoryCall::Remember {
                kind: MemoryKind::Rule,
                scope: Some(MemoryScope::Owner),
                text: "Keep the deploy notes current.".to_owned(),
                replaces: vec![replaced],
            })
        );

        // A write without text or with an unknown field is refused.
        assert!(parse("remember", r#"{"kind":"note","scope":"user","text":"  "}"#).is_err());
        assert!(
            parse(
                "remember",
                r#"{"kind":"note","scope":"user","text":"x","surprise":1}"#
            )
            .is_err()
        );
        // A recorded call may name the scope it was written with; a Model
        // call omits it and lets the conversation decide.
        assert_eq!(
            parse("remember", r#"{"kind":"note","scope":"group","text":"x"}"#).unwrap(),
            Call::Memory(MemoryCall::Remember {
                kind: MemoryKind::Note,
                scope: Some(MemoryScope::Group),
                text: "x".to_owned(),
                replaces: Vec::new(),
            })
        );
        assert_eq!(
            parse("remember", r#"{"kind":"note","text":"x"}"#).unwrap(),
            Call::Memory(MemoryCall::Remember {
                kind: MemoryKind::Note,
                scope: None,
                text: "x".to_owned(),
                replaces: Vec::new(),
            })
        );
        assert!(parse("remember", r#"{"kind":"fact","scope":"owner","text":"x"}"#).is_err());
    }

    #[test]
    fn a_handoff_to_bot_carries_its_target_and_text() {
        let bot = Id::new();
        assert_eq!(
            parse(
                HANDOFF_TO_BOT,
                &serde_json::json!({"to": bot.to_string(), "text": "take over"}).to_string()
            )
            .unwrap(),
            Call::Space(SpaceCall::HandoffToBot {
                to: bot.to_string(),
                text: "take over".to_owned(),
            })
        );
        // The Space resolves the name, so any non-blank target parses. Only
        // the surrounding whitespace is trimmed here; the Space strips `@`.
        for (to, stored) in [
            ("Helper", "Helper"),
            ("@Helper", "@Helper"),
            ("  Helper  ", "Helper"),
        ] {
            assert_eq!(
                parse(
                    HANDOFF_TO_BOT,
                    &serde_json::json!({"to": to, "text": "x"}).to_string()
                )
                .unwrap(),
                Call::Space(SpaceCall::HandoffToBot {
                    to: stored.to_owned(),
                    text: "x".to_owned(),
                }),
                "{to}"
            );
        }
        assert!(parse(HANDOFF_TO_BOT, r#"{"to":"  ","text":"x"}"#).is_err());
        assert!(
            parse(
                HANDOFF_TO_BOT,
                &serde_json::json!({"to": bot, "text": " "}).to_string()
            )
            .is_err()
        );
        assert!(
            parse(
                HANDOFF_TO_BOT,
                &serde_json::json!({"to": "x".repeat(201), "text": "x"}).to_string()
            )
            .is_err(),
            "an oversized target is refused"
        );
        assert!(
            parse(
                HANDOFF_TO_BOT,
                &serde_json::json!({"to": "Helper", "text": "x".repeat(8_001)}).to_string()
            )
            .is_err(),
            "an oversized instruction is refused"
        );
        let spec = specs()
            .into_iter()
            .find(|spec| spec.name == HANDOFF_TO_BOT)
            .expect("the handoff_to_bot schema");
        assert_eq!(
            spec.parameters["properties"]["to"]["maxLength"],
            serde_json::json!(200)
        );
        assert_eq!(
            spec.parameters["properties"]["text"]["maxLength"],
            serde_json::json!(8000)
        );
        assert!(
            spec.description.contains("task_create"),
            "the description points parallel work at Board Tasks: {}",
            spec.description
        );
    }

    #[test]
    fn task_plan_parses_whole_or_not_at_all_and_binds_its_call() {
        let bot = neha::id::Id::new();
        let mut parsed = parse(
            TASK_PLAN,
            &serde_json::json!({"tasks": [
                {"key": "draft", "text": "Draft", "assignee": bot},
                {"text": "Review", "needs": ["draft"], "tags": ["review"]},
            ]})
            .to_string(),
        )
        .expect("a well-formed plan parses");
        parsed.bind_call_id("call-7");
        let Call::Space(SpaceCall::Task(super::TaskCall::Plan { call, tasks })) = parsed else {
            panic!("task_plan is a Task call");
        };
        assert_eq!(call, "call-7", "the loop binds the Model's call identity");
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].assignee, Some(bot));
        assert_eq!(tasks[1].needs, vec!["draft".to_owned()]);

        // A field the schema does not name refuses the whole plan, even when it
        // sits on one Task among valid ones.
        for arguments in [
            serde_json::json!({"tasks": [{"text": "a"}, {"text": "b", "owner": "x"}]}),
            serde_json::json!({"tasks": [{"text": "a"}], "board": "x"}),
        ] {
            assert!(
                parse(TASK_PLAN, &arguments.to_string()).is_err(),
                "{arguments} is refused"
            );
        }

        let Ok(Call::Space(SpaceCall::Task(super::TaskCall::Create { assignee, .. }))) = parse(
            TASK_CREATE,
            &serde_json::json!({"text": "Ship", "assignee": bot}).to_string(),
        ) else {
            panic!("task_create parses with an assignee");
        };
        assert_eq!(assignee, Some(bot));
    }

    #[test]
    fn the_renamed_tools_have_no_old_aliases() {
        assert_eq!(
            NAMES.len(),
            82,
            "the built-in vocabulary plus space_list_members, space_create_invite, \
             present_action, present_card, library_search, task_plan, bot_template_inspect, \
             and bot_template_stage leaves 82 built-in slots after delete_credential is retired"
        );
        let declared: Vec<_> = specs().into_iter().chain(automation_specs()).collect();
        for name in [BOT_TEMPLATE_INSPECT, BOT_TEMPLATE_STAGE] {
            assert!(is_builtin(name), "{name} is a built-in tool");
            assert!(is_bot_template(name), "{name} is a Bot template tool");
            assert!(
                !specs().iter().any(|spec| spec.name == name),
                "{name} is offered only to an eligible Run"
            );
        }
        for name in super::AUTOMATION_NAMES {
            assert!(
                declared.iter().any(|spec| spec.name == name),
                "{name} has a schema"
            );
            assert!(is_automation(name), "{name} is an Automation tool");
        }
        assert!(
            !specs().iter().any(|spec| is_automation(&spec.name)),
            "Automation tools are loaded on demand, never offered by default"
        );
        for name in CREDENTIAL_NAMES {
            assert!(
                declared.iter().any(|spec| spec.name == name),
                "{name} has a schema"
            );
        }
        // A pre-release name is not kept as an alias.
        for old in [
            "thread_reply",
            "standing_work_create",
            "standing_work_list",
            "standing_work_update",
            "standing_work_pause",
            "standing_work_remove",
            "standing_work_run",
            "list_vault",
            "forget_credential",
        ] {
            assert!(!is_builtin(old), "{old} is no longer offered");
            assert!(
                !declared.iter().any(|spec| spec.name == old),
                "{old} has no schema"
            );
            assert!(parse(old, "{}").is_err(), "{old} does not parse");
        }
        let work = Id::new();
        assert_eq!(
            parse(AUTOMATION_LIST, "{}").unwrap(),
            Call::Space(SpaceCall::StandingWork(StandingWorkCall::List))
        );
        let named = serde_json::json!({"work": work}).to_string();
        for (name, call) in [
            (AUTOMATION_PAUSE, StandingWorkCall::Pause { work }),
            (AUTOMATION_DELETE, StandingWorkCall::Remove { work }),
            (AUTOMATION_RUN, StandingWorkCall::Run { work }),
        ] {
            assert_eq!(
                parse(name, &named).unwrap(),
                Call::Space(SpaceCall::StandingWork(call)),
                "{name}"
            );
        }
        let create = serde_json::json!({
            "name": "daily",
            "when": {"kind": "schedule", "every_seconds": 300},
            "prompt": "check",
        })
        .to_string();
        assert!(matches!(
            parse(AUTOMATION_CREATE, &create).unwrap(),
            Call::Space(SpaceCall::StandingWork(StandingWorkCall::Create { .. }))
        ));
        let update = serde_json::json!({"work": work, "name": "renamed"}).to_string();
        assert!(matches!(
            parse(AUTOMATION_UPDATE, &update).unwrap(),
            Call::Space(SpaceCall::StandingWork(StandingWorkCall::Update(_)))
        ));
        assert_eq!(
            parse(LIST_CREDENTIALS, "{}").unwrap(),
            Call::Vault(VaultCall::List)
        );
    }

    #[test]
    fn automation_tools_state_when_to_use_them_and_how_to_finish() {
        let declared = automation_specs();
        assert_eq!(
            declared
                .iter()
                .map(|spec| spec.name.as_str())
                .collect::<Vec<_>>(),
            super::AUTOMATION_NAMES.as_slice(),
            "the group carries the six Automation tools in a stable order"
        );
        let find = |name: &str| {
            declared
                .iter()
                .find(|spec| spec.name == name)
                .unwrap_or_else(|| panic!("{name} has a schema"))
        };
        let create = find(AUTOMATION_CREATE);
        for phrase in [
            "Result has `message`",
            "confirm the schedule to the User from `message`",
            "keeping its date, time, weekday, and zone exact",
            "never computing them yourself",
            "do not test-run it or install dependencies",
            "unless explicitly asked to run now or check the environment",
            "space_paused: true",
            "paused until resumed",
        ] {
            assert!(
                create.description.contains(phrase),
                "automation_create states {phrase:?}: {}",
                create.description
            );
        }
        for name in [AUTOMATION_UPDATE, AUTOMATION_PAUSE, AUTOMATION_DELETE] {
            let description = &find(name).description;
            assert!(
                description.contains("Call only when the User explicitly asks this turn"),
                "{name} states its call boundary: {description}"
            );
        }
        let list = find(AUTOMATION_LIST);
        for phrase in [
            "next due time",
            "`next_due_text`",
            "exact local date, time, weekday, and zone",
            "never compute a weekday yourself",
            "space_paused: true",
        ] {
            assert!(
                list.description.contains(phrase),
                "automation_list states {phrase:?}: {}",
                list.description
            );
        }
        for name in [AUTOMATION_UPDATE, AUTOMATION_PAUSE] {
            let description = &find(name).description;
            assert!(
                description.contains("Result has `message`"),
                "{name} states the confirmation field: {description}"
            );
        }
        assert!(
            find(AUTOMATION_UPDATE)
                .description
                .contains("never computing them yourself")
        );
        assert!(
            find(AUTOMATION_RUN)
                .description
                .contains("Run an Automation once now")
        );
        assert!(
            !specs().iter().any(|spec| is_automation(&spec.name)),
            "the default offer never carries an Automation tool"
        );
    }

    #[test]
    fn the_retired_delete_credential_tool_is_no_longer_offered() {
        assert!(
            !NAMES.contains(&DELETE_CREDENTIAL),
            "delete_credential is not a built-in tool anymore"
        );
        assert!(
            !specs().iter().any(|spec| spec.name == DELETE_CREDENTIAL),
            "delete_credential has no schema offered to the Model"
        );
        assert!(!is_builtin(DELETE_CREDENTIAL));
        assert!(!is_computer(DELETE_CREDENTIAL));
        // A Run in flight across the upgrade can still replay the call: the
        // Vault path recognizes it so the Space records a plain refusal.
        assert!(is_credential(DELETE_CREDENTIAL));
        assert_eq!(
            parse(DELETE_CREDENTIAL, r#"{"name":"site-api-key"}"#).unwrap(),
            Call::Vault(VaultCall::Delete {
                name: "site-api-key".to_owned(),
            })
        );
    }

    #[test]
    fn a_forget_call_names_ids_or_text() {
        let memory = Id::new();
        let by_id = serde_json::json!({"ids": [memory]});
        assert_eq!(
            parse("forget", &by_id.to_string()).unwrap(),
            Call::Memory(MemoryCall::Forget {
                ids: vec![memory],
                text: None,
            })
        );

        let by_text = serde_json::json!({"text": "stale note"});
        assert_eq!(
            parse("forget", &by_text.to_string()).unwrap(),
            Call::Memory(MemoryCall::Forget {
                ids: Vec::new(),
                text: Some("stale note".to_owned()),
            })
        );

        assert!(parse("forget", "{}").is_err(), "a forget names its entries");
        assert!(parse("forget", r#"{"text":"  "}"#).is_err());
        assert!(parse("forget", r#"{"ids":[],"other":1}"#).is_err());
    }

    #[test]
    fn a_list_call_takes_nothing() {
        assert_eq!(
            parse("list_memories", "{}").unwrap(),
            Call::Memory(MemoryCall::List)
        );
        assert!(parse("list_memories", r#"{"all":true}"#).is_err());
    }

    /// Parses a history search that must be accepted, and keeps its call.
    fn search_history_call(arguments: serde_json::Value) -> SearchHistoryCall {
        let Call::Memory(MemoryCall::SearchHistory(call)) =
            parse(SEARCH_HISTORY, &arguments.to_string()).expect("a search history call")
        else {
            panic!("a search history call is a memory search");
        };

        call
    }

    /// Parses a history read that must be accepted, and keeps its call.
    fn read_history_call(arguments: serde_json::Value) -> ReadHistoryCall {
        let Call::Memory(MemoryCall::ReadHistory(call)) =
            parse(READ_HISTORY, &arguments.to_string()).expect("a read history call")
        else {
            panic!("a read history call is a memory read");
        };

        call
    }

    #[test]
    fn the_history_tools_are_declared_and_strict() {
        let declared = specs();
        for name in [SEARCH_HISTORY, READ_HISTORY] {
            let spec = declared
                .iter()
                .find(|spec| spec.name == name)
                .unwrap_or_else(|| panic!("{name} has a schema"));
            assert_eq!(
                spec.parameters["additionalProperties"], false,
                "{name} refuses a field it does not declare"
            );
            assert!(NAMES.contains(&name), "{name} is a built-in tool");
            assert!(RECORD_NAMES.contains(&name), "{name} runs as a Record call");
        }
    }

    #[test]
    fn the_group_tools_are_declared_and_run_as_record_calls() {
        let declared = specs();
        for name in [GROUP_READ, GROUP_SEARCH] {
            let spec = declared
                .iter()
                .find(|spec| spec.name == name)
                .unwrap_or_else(|| panic!("{name} has a schema"));
            assert_eq!(
                spec.parameters["additionalProperties"], false,
                "{name} refuses a field it does not declare"
            );
            assert!(NAMES.contains(&name), "{name} is a built-in tool");
            assert!(RECORD_NAMES.contains(&name), "{name} runs as a Record call");
            assert!(is_memory(name), "{name} is answered by the loop");
            assert!(!is_computer(name), "{name} never runs on the Computer");
        }
        assert_eq!(
            specs().iter().position(|spec| spec.name == GROUP_READ),
            specs()
                .iter()
                .position(|spec| spec.name == READ_HISTORY)
                .map(|at| at + 1),
            "the group tools follow read_history in the offered order"
        );
    }

    #[test]
    fn a_group_read_call_defaults_and_bounds_its_pages() {
        assert_eq!(
            parse(GROUP_READ, "{}").unwrap(),
            Call::Memory(MemoryCall::GroupRead(GroupReadCall {
                thread: None,
                limit: DEFAULT_GROUP_THREADS,
                before: None,
            }))
        );
        let thread = Id::new();
        assert_eq!(
            parse(
                GROUP_READ,
                &serde_json::json!({"thread": thread, "before": 7}).to_string()
            )
            .unwrap(),
            Call::Memory(MemoryCall::GroupRead(GroupReadCall {
                thread: Some(thread),
                limit: DEFAULT_GROUP_MESSAGES,
                before: Seq::from_i64(7),
            }))
        );
        let Call::Memory(MemoryCall::GroupRead(call)) = parse(
            GROUP_READ,
            &serde_json::json!({"limit": MAX_GROUP_THREADS}).to_string(),
        )
        .unwrap() else {
            panic!("a group read call is a Record call");
        };
        assert_eq!(call.limit, MAX_GROUP_THREADS);
        let Call::Memory(MemoryCall::GroupRead(call)) = parse(
            GROUP_READ,
            &serde_json::json!({"thread": thread, "limit": MAX_GROUP_MESSAGES}).to_string(),
        )
        .unwrap() else {
            panic!("a group read call is a Record call");
        };
        assert_eq!(call.limit, MAX_GROUP_MESSAGES);

        for arguments in [
            serde_json::json!({"limit": 0}),
            serde_json::json!({"limit": MAX_GROUP_THREADS + 1}),
            serde_json::json!({"thread": thread, "limit": MAX_GROUP_MESSAGES + 1}),
            serde_json::json!({"before": 0}),
            serde_json::json!({"thread": "not-an-id"}),
            serde_json::json!({"limit": 1, "unknown": true}),
        ] {
            assert!(
                parse(GROUP_READ, &arguments.to_string()).is_err(),
                "{arguments}"
            );
        }
    }

    #[test]
    fn a_group_search_call_requires_a_bounded_query() {
        assert_eq!(
            parse(GROUP_SEARCH, r#"{"query":"  deploy   notes Deploy "}"#).unwrap(),
            Call::Memory(MemoryCall::GroupSearch(GroupSearchCall {
                terms: vec!["deploy".to_owned(), "notes".to_owned()],
                limit: 10,
            }))
        );
        let Call::Memory(MemoryCall::GroupSearch(call)) = parse(
            GROUP_SEARCH,
            &serde_json::json!({"query": "deploy", "limit": MAX_GROUP_MATCHES}).to_string(),
        )
        .unwrap() else {
            panic!("a group search call is a Record call");
        };
        assert_eq!(call.limit, MAX_GROUP_MATCHES);

        for arguments in [
            serde_json::json!({}),
            serde_json::json!({"query": "   "}),
            serde_json::json!({"query": "de\u{0}ploy"}),
            serde_json::json!({"query": "x".repeat(257)}),
            serde_json::json!({"query": "deploy", "limit": 0}),
            serde_json::json!({"query": "deploy", "limit": MAX_GROUP_MATCHES + 1}),
            serde_json::json!({"query": "deploy", "thread": Id::new()}),
        ] {
            assert!(
                parse(GROUP_SEARCH, &arguments.to_string()).is_err(),
                "{arguments}"
            );
        }
        let nine = (1..=9)
            .map(|index| format!("word{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            parse(
                GROUP_SEARCH,
                &serde_json::json!({"query": nine}).to_string()
            )
            .is_err(),
            "a Group search looks for at most eight words"
        );
    }

    #[test]
    fn the_canvas_tools_are_declared_and_run_as_record_calls() {
        let declared = specs();
        for name in [CANVAS_READ, CANVAS_EDIT] {
            let spec = declared
                .iter()
                .find(|spec| spec.name == name)
                .unwrap_or_else(|| panic!("{name} has a schema"));
            assert_eq!(
                spec.parameters["additionalProperties"], false,
                "{name} refuses a field it does not declare"
            );
            assert!(NAMES.contains(&name), "{name} is a built-in tool");
            assert!(RECORD_NAMES.contains(&name), "{name} runs as a Record call");
            assert!(is_memory(name), "{name} is answered by the loop");
            assert!(!is_computer(name), "{name} never runs on the Computer");
        }
        let edit = declared
            .iter()
            .find(|spec| spec.name == CANVAS_EDIT)
            .expect("the canvas edit schema");
        assert_eq!(
            edit.parameters["required"],
            serde_json::json!(["expected_revision", "new_text"])
        );
        assert_eq!(
            edit.parameters["properties"]["expected_revision"]["minimum"],
            0
        );
        assert_eq!(edit.parameters["properties"]["old_text"]["minLength"], 1);
        assert_eq!(
            specs().iter().position(|spec| spec.name == CANVAS_READ),
            specs()
                .iter()
                .position(|spec| spec.name == GROUP_SEARCH)
                .map(|at| at + 1),
            "the canvas tools follow the group tools in the offered order"
        );
    }

    #[test]
    fn a_canvas_edit_carries_a_revision_and_refuses_unbounded_text() {
        assert_eq!(
            parse(CANVAS_READ, "{}").unwrap(),
            Call::Memory(MemoryCall::CanvasRead)
        );
        assert_eq!(
            parse(
                CANVAS_EDIT,
                r##"{"expected_revision":0,"new_text":"# Plan"}"##
            )
            .unwrap(),
            Call::Memory(MemoryCall::CanvasEdit(CanvasEditCall {
                expected_revision: 0,
                old_text: None,
                new_text: "# Plan".to_owned(),
            }))
        );
        assert_eq!(
            parse(
                CANVAS_EDIT,
                r#"{"expected_revision":12,"old_text":"old","new_text":"new"}"#,
            )
            .unwrap(),
            Call::Memory(MemoryCall::CanvasEdit(CanvasEditCall {
                expected_revision: 12,
                old_text: Some("old".to_owned()),
                new_text: "new".to_owned(),
            }))
        );

        for arguments in [
            r#"{}"#.to_owned(),
            r#"{"new_text":"x"}"#.to_owned(),
            r#"{"expected_revision":-1,"new_text":"x"}"#.to_owned(),
            r#"{"expected_revision":18446744073709551616,"new_text":"x"}"#.to_owned(),
            r#"{"expected_revision":0,"old_text":"","new_text":"x"}"#.to_owned(),
            r#"{"expected_revision":0,"old_text":7,"new_text":"x"}"#.to_owned(),
            r#"{"expected_revision":0,"new_text":"x","extra":1}"#.to_owned(),
            serde_json::json!({"expected_revision": 0, "new_text": "a\u{0}b"}).to_string(),
            serde_json::json!({
                "expected_revision": 0,
                "new_text": "x".repeat(MAX_GROUP_CANVAS_BYTES + 1),
            })
            .to_string(),
        ] {
            assert!(parse(CANVAS_EDIT, &arguments).is_err(), "{arguments}");
        }
        // An empty replacement clears the whole Canvas; only `old_text` may
        // not be empty, because it names one exact occurrence.
        assert_eq!(
            parse(CANVAS_EDIT, r#"{"expected_revision":4,"new_text":""}"#).unwrap(),
            Call::Memory(MemoryCall::CanvasEdit(CanvasEditCall {
                expected_revision: 4,
                old_text: None,
                new_text: String::new(),
            }))
        );
        assert!(
            parse(CANVAS_READ, r#"{"limit":1}"#).is_err(),
            "canvas_read takes no argument"
        );
    }

    #[test]
    fn a_search_history_call_splits_and_bounds_its_query() {
        // Every word must match, in the order the Model wrote them, and a
        // word that folds to one already named spends the same slot.
        assert_eq!(
            parse(SEARCH_HISTORY, r#"{"query":"  deploy   notes\tDeploy "}"#).unwrap(),
            Call::Memory(MemoryCall::SearchHistory(SearchHistoryCall {
                terms: vec!["deploy".to_owned(), "notes".to_owned()],
                thread: None,
                author: None,
                since: None,
                until: None,
                before_seq: None,
                limit: 10,
            }))
        );

        // An exact repeat is one term, kept where it first appeared.
        assert_eq!(
            search_history_call(serde_json::json!({"query": "deploy notes deploy"})).terms,
            vec!["deploy", "notes"]
        );

        // A whitespace-only query names no word, so it lists recent history.
        assert!(
            search_history_call(serde_json::json!({"query": "   "}))
                .terms
                .is_empty()
        );

        // Eight distinct words are the limit; a ninth is refused.
        let eight = (1..=8)
            .map(|index| format!("word{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        let call = search_history_call(serde_json::json!({"query": eight}));
        assert_eq!(call.terms.len(), 8);

        // A case variant of a named word does not pass the limit.
        let eight_with_variant = format!("{eight} WORD1");
        assert_eq!(
            search_history_call(serde_json::json!({"query": eight_with_variant}))
                .terms
                .len(),
            8
        );

        let nine = (1..=9)
            .map(|index| format!("word{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            parse(
                SEARCH_HISTORY,
                &serde_json::json!({"query": nine}).to_string()
            )
            .is_err(),
            "a search looks for at most eight words"
        );

        // The byte bound counts the whole query, not its words.
        let at_the_bound = "x".repeat(256);
        let call = search_history_call(serde_json::json!({"query": at_the_bound}));
        assert_eq!(call.terms[0].len(), 256);
        assert!(
            parse(
                SEARCH_HISTORY,
                &serde_json::json!({"query": "x".repeat(257)}).to_string()
            )
            .is_err(),
            "a search looks for at most 256 bytes"
        );
        assert!(
            parse(SEARCH_HISTORY, r#"{"query":"before\u0000after"}"#).is_err(),
            "a history search cannot contain NUL"
        );
    }

    #[test]
    fn a_search_history_call_filters_its_results() {
        for (text, expected) in [("user", HistoryAuthor::User), ("bot", HistoryAuthor::Bot)] {
            assert_eq!(
                search_history_call(serde_json::json!({"author": text})).author,
                Some(expected)
            );
        }
        assert!(parse(SEARCH_HISTORY, r#"{"author":"owner"}"#).is_err());

        // A date names the whole UTC day: since takes its first microsecond,
        // until its last.
        let call =
            search_history_call(serde_json::json!({"since": "2025-12-01", "until": "2025-12-02"}));
        assert_eq!(
            call.since.map(|since| since.to_string()).as_deref(),
            Some("2025-12-01T00:00:00Z"),
            "a date starts at the day's first microsecond"
        );
        assert_eq!(
            call.until.map(|until| until.to_string()).as_deref(),
            Some("2025-12-02T23:59:59.999999Z"),
            "a date ends at the day's last microsecond"
        );

        // An RFC 3339 instant is exact, and its offset is normalized to UTC.
        let call = search_history_call(serde_json::json!({
            "since": "2025-12-01T08:30:00+08:00",
            "until": "2025-12-02T12:00:00Z",
        }));
        assert_eq!(
            call.since.map(|since| since.to_string()).as_deref(),
            Some("2025-12-01T00:30:00Z")
        );
        assert_eq!(
            call.until.map(|until| until.to_string()).as_deref(),
            Some("2025-12-02T12:00:00Z")
        );

        // A range that ends before it starts, and text that is neither an
        // instant nor a date, are refused.
        for arguments in [
            r#"{"since":"2025-12-02","until":"2025-12-01"}"#,
            r#"{"since":"yesterday"}"#,
            r#"{"until":"2025-13-01"}"#,
        ] {
            assert!(parse(SEARCH_HISTORY, arguments).is_err(), "{arguments}");
        }

        // A cursor below one is not in the record.
        assert_eq!(
            search_history_call(serde_json::json!({"before_seq": 42}))
                .before_seq
                .map(Seq::as_i64),
            Some(42)
        );
        for arguments in [
            r#"{"before_seq":0}"#,
            r#"{"before_seq":-1}"#,
            r#"{"query":"deploy","surprise":1}"#,
        ] {
            assert!(parse(SEARCH_HISTORY, arguments).is_err(), "{arguments}");
        }

        // A search returns 1 to 20 matches; ten when the call names no limit.
        for limit in [1, 20] {
            assert_eq!(
                search_history_call(serde_json::json!({"limit": limit})).limit,
                limit
            );
        }
        for arguments in [r#"{"limit":0}"#, r#"{"limit":21}"#] {
            assert!(parse(SEARCH_HISTORY, arguments).is_err(), "{arguments}");
        }
    }

    #[test]
    fn a_read_history_call_reads_a_window() {
        assert_eq!(
            parse(READ_HISTORY, "{}").unwrap(),
            Call::Memory(MemoryCall::ReadHistory(ReadHistoryCall::Window {
                around_seq: None,
                after_seq: None,
                before_seq: None,
                thread: None,
                limit: 20,
            }))
        );

        let thread = Id::new();
        assert_eq!(
            parse(
                READ_HISTORY,
                &serde_json::json!({
                    "around_seq": 42,
                    "thread": thread.to_string(),
                    "limit": 7,
                })
                .to_string()
            )
            .unwrap(),
            Call::Memory(MemoryCall::ReadHistory(ReadHistoryCall::Window {
                around_seq: Some(Seq::from_i64(42).unwrap()),
                after_seq: None,
                before_seq: None,
                thread: Some(thread),
                limit: 7,
            }))
        );

        // after_seq and before_seq together read a range; around_seq centers a
        // window and cannot be combined with either.
        assert_eq!(
            read_history_call(serde_json::json!({"after_seq": 5, "before_seq": 9})),
            ReadHistoryCall::Window {
                around_seq: None,
                after_seq: Some(Seq::from_i64(5).unwrap()),
                before_seq: Some(Seq::from_i64(9).unwrap()),
                thread: None,
                limit: 20,
            }
        );
        for arguments in [
            r#"{"around_seq":1,"after_seq":2}"#,
            r#"{"around_seq":1,"before_seq":2}"#,
            r#"{"after_seq":9,"before_seq":9}"#,
            r#"{"after_seq":10,"before_seq":9}"#,
            r#"{"around_seq":0}"#,
            r#"{"around_seq":-1}"#,
            r#"{"after_seq":0}"#,
            r#"{"after_seq":-1}"#,
            r#"{"before_seq":0}"#,
            r#"{"before_seq":-1}"#,
            r#"{"thread":"not-an-id"}"#,
            r#"{"around_seq":1,"surprise":1}"#,
        ] {
            assert!(parse(READ_HISTORY, arguments).is_err(), "{arguments}");
        }

        // A window returns 1 to 40 Messages; twenty when the call names no
        // limit.
        for limit in [1, 40] {
            assert_eq!(
                read_history_call(serde_json::json!({"limit": limit})),
                ReadHistoryCall::Window {
                    around_seq: None,
                    after_seq: None,
                    before_seq: None,
                    thread: None,
                    limit,
                }
            );
        }
        for arguments in [r#"{"limit":0}"#, r#"{"limit":41}"#] {
            assert!(parse(READ_HISTORY, arguments).is_err(), "{arguments}");
        }
    }

    #[test]
    fn a_read_history_call_reads_a_recorded_result() {
        assert_eq!(
            parse(READ_HISTORY, r#"{"call_id":"call-a"}"#).unwrap(),
            Call::Memory(MemoryCall::ReadHistory(ReadHistoryCall::Result {
                call: "call-a".to_owned(),
                offset: 0,
                limit: 16_384,
            }))
        );

        // The call id is trimmed, and offset skips bytes of the result.
        assert_eq!(
            read_history_call(serde_json::json!({
                "call_id": "  call-a  ",
                "offset": 120,
                "limit": 24_576,
            })),
            ReadHistoryCall::Result {
                call: "call-a".to_owned(),
                offset: 120,
                limit: 24_576,
            }
        );

        // A recorded result is read in pieces of 1 to 24576 bytes.
        for limit in [1, 24_576] {
            let call = read_history_call(serde_json::json!({"call_id": "call-a", "limit": limit}));
            assert_eq!(
                call,
                ReadHistoryCall::Result {
                    call: "call-a".to_owned(),
                    offset: 0,
                    limit,
                }
            );
        }
        for arguments in [
            r#"{"call_id":"call-a","limit":0}"#,
            r#"{"call_id":"call-a","limit":24577}"#,
        ] {
            assert!(parse(READ_HISTORY, arguments).is_err(), "{arguments}");
        }

        // offset applies only to a recorded result.
        for arguments in [r#"{"offset":0}"#, r#"{"offset":5}"#] {
            assert!(parse(READ_HISTORY, arguments).is_err(), "{arguments}");
        }
        assert!(
            parse(READ_HISTORY, r#"{"call_id":"call-a","offset":0}"#).is_ok(),
            "offset reads from the start of a recorded result"
        );

        // A recorded result and a window of Messages are different reads.
        let thread = Id::new();
        for arguments in [
            serde_json::json!({"call_id": "call-a", "around_seq": 1}),
            serde_json::json!({"call_id": "call-a", "after_seq": 1}),
            serde_json::json!({"call_id": "call-a", "before_seq": 1}),
            serde_json::json!({"call_id": "call-a", "thread": thread.to_string()}),
        ] {
            assert!(
                parse(READ_HISTORY, &arguments.to_string()).is_err(),
                "{arguments}"
            );
        }

        // The call id is 1 to 256 bytes; the bound itself is accepted.
        let at_the_bound = "c".repeat(256);
        assert_eq!(
            read_history_call(serde_json::json!({"call_id": at_the_bound.clone()})),
            ReadHistoryCall::Result {
                call: at_the_bound,
                offset: 0,
                limit: 16_384,
            }
        );
        for arguments in [
            r#"{"call_id":""}"#,
            r#"{"call_id":"   "}"#,
            r#"{"call_id":"call-a","surprise":1}"#,
        ] {
            assert!(parse(READ_HISTORY, arguments).is_err(), "{arguments}");
        }
        assert!(
            parse(
                READ_HISTORY,
                &serde_json::json!({"call_id": "c".repeat(257)}).to_string()
            )
            .is_err(),
            "a call id is at most 256 bytes"
        );
        // Padding or NUL bytes in call_id are judged before trimming.
        assert!(
            parse(
                READ_HISTORY,
                &serde_json::json!({"call_id": format!(" {} ", "c".repeat(255))}).to_string()
            )
            .is_err(),
            "padding counts toward the call_id byte limit"
        );
        assert!(
            parse(
                READ_HISTORY,
                &serde_json::json!({"call_id": "call\0a"}).to_string()
            )
            .is_err(),
            "a call_id rejects NUL bytes"
        );
    }

    #[test]
    fn a_plan_call_carries_the_whole_list() {
        let arguments = serde_json::json!({
            "entries": [
                {"title": "Read the receipts", "state": "done"},
                {"title": "  Buy the pass  ", "state": "doing"},
                {"title": "Email finance", "state": "pending"},
            ]
        });
        assert_eq!(
            parse("plan", &arguments.to_string()).unwrap(),
            Call::Plan(PlanCall {
                entries: vec![
                    PlanEntry {
                        title: "Read the receipts".to_owned(),
                        state: PlanState::Done,
                    },
                    PlanEntry {
                        title: "Buy the pass".to_owned(),
                        state: PlanState::Doing,
                    },
                    PlanEntry {
                        title: "Email finance".to_owned(),
                        state: PlanState::Pending,
                    },
                ],
            })
        );

        // An empty list clears the plan.
        assert_eq!(
            parse("plan", r#"{"entries":[]}"#).unwrap(),
            Call::Plan(PlanCall {
                entries: Vec::new()
            })
        );

        // A bad state, a blank title, an unknown field, or no list is refused.
        assert!(parse("plan", r#"{"entries":[{"title":"x","state":"blocked"}]}"#).is_err());
        assert!(parse("plan", r#"{"entries":[{"title":"  ","state":"done"}]}"#).is_err());
        assert!(
            parse(
                "plan",
                r#"{"entries":[{"title":"x","state":"done","id":"y"}]}"#
            )
            .is_err()
        );
        assert!(parse("plan", r#"{}"#).is_err());
        assert!(parse("plan", r#"{"entries":[{"title":"x"}]}"#).is_err());
    }

    #[test]
    fn a_plan_call_keeps_its_bounds() {
        let long_title = "x".repeat(MAX_PLAN_TITLE_BYTES + 1);
        let over = serde_json::json!({
            "entries": [{"title": long_title, "state": "pending"}]
        });
        assert!(parse("plan", &over.to_string()).is_err());

        let too_many = serde_json::json!({
            "entries": (0..MAX_PLAN_ENTRIES + 1)
                .map(|index| serde_json::json!({"title": format!("line {index}"), "state": "pending"}))
                .collect::<Vec<_>>()
        });
        assert!(parse("plan", &too_many.to_string()).is_err());

        let at_the_bounds = serde_json::json!({
            "entries": (0..MAX_PLAN_ENTRIES)
                .map(|_| serde_json::json!({
                    "title": "x".repeat(MAX_PLAN_TITLE_BYTES),
                    "state": "pending"
                }))
                .collect::<Vec<_>>()
        });
        let call = parse("plan", &at_the_bounds.to_string()).unwrap();
        let Call::Plan(call) = call else {
            panic!("a plan call is a plan");
        };
        assert_eq!(call.entries.len(), MAX_PLAN_ENTRIES);
        assert_eq!(call.entries[0].title.len(), MAX_PLAN_TITLE_BYTES);
    }

    #[test]
    fn a_plan_title_is_judged_as_written() {
        // Trimming must not let a title larger than the bound through: the
        // record and the tool measure the text the Bot wrote.
        let limit = neha::record::MAX_PLAN_TITLE_BYTES;
        let over = format!("{} ", "x".repeat(limit));
        let arguments = serde_json::json!({
            "entries": [{"title": over, "state": "pending"}]
        });
        assert!(parse("plan", &arguments.to_string()).is_err());

        let at_the_bound = serde_json::json!({
            "entries": [{"title": "x".repeat(limit), "state": "pending"}]
        });
        assert!(parse("plan", &at_the_bound.to_string()).is_ok());
    }

    #[test]
    fn a_plan_answer_counts_the_done_lines() {
        let entries = vec![
            PlanEntry {
                title: "a".to_owned(),
                state: PlanState::Done,
            },
            PlanEntry {
                title: "b".to_owned(),
                state: PlanState::Doing,
            },
            PlanEntry {
                title: "c".to_owned(),
                state: PlanState::Pending,
            },
        ];
        assert_eq!(plan_output(&entries), "Plan updated: 1 of 3 done.");
        assert_eq!(plan_output(&[]), "Plan cleared.");
    }

    #[test]
    fn the_vault_tools_become_vault_calls() {
        let arguments = serde_json::json!({
            "label": "Deploy key",
            "purpose": "Push the release",
            "kind": "secret",
            "name": "site-api-key",
        });
        let request = VaultCall::Request {
            label: "Deploy key".to_owned(),
            purpose: "Push the release".to_owned(),
            kind: VaultKind::Secret,
            name: Some("site-api-key".to_owned()),
            replace: false,
            ephemeral_only: false,
            template: None,
            schema: None,
            defaults: None,
        };
        assert_eq!(
            parse(REQUEST_CREDENTIAL, &arguments.to_string()).unwrap(),
            Call::Vault(request.clone())
        );
        // The Space parses a recorded call again with the same rules.
        assert_eq!(
            vault(REQUEST_CREDENTIAL, &arguments.to_string()).unwrap(),
            request
        );

        let replace = serde_json::json!({
            "label": "Deploy key",
            "purpose": "Push the release",
            "kind": "secret",
            "name": "site-api-key",
            "replace": true,
        });
        assert_eq!(
            parse(REQUEST_CREDENTIAL, &replace.to_string()).unwrap(),
            Call::Vault(VaultCall::Request {
                label: "Deploy key".to_owned(),
                purpose: "Push the release".to_owned(),
                kind: VaultKind::Secret,
                name: Some("site-api-key".to_owned()),
                replace: true,
                ephemeral_only: false,
                template: None,
                schema: None,
                defaults: None,
            })
        );

        let otp = serde_json::json!({
            "label": "Amazon verification code",
            "purpose": "Finish signing in to Amazon",
            "ephemeral_only": true,
            "schema": {
                "type": "object",
                "fields": [
                    {"key": "code", "type": "string", "title": "Code", "format": "one_time_code", "x-secret": true},
                ],
                "required": ["code"],
            },
        });
        assert!(matches!(
            parse(REQUEST_CREDENTIAL, &otp.to_string()).unwrap(),
            Call::Vault(VaultCall::Request {
                kind: VaultKind::Secret,
                name: None,
                ephemeral_only: true,
                ..
            })
        ));

        assert_eq!(
            parse(LIST_CREDENTIALS, "{}").unwrap(),
            Call::Vault(VaultCall::List)
        );
        assert_eq!(vault(LIST_CREDENTIALS, "{}").unwrap(), VaultCall::List);
        let forget = r#"{"name":"site-api-key"}"#;
        assert_eq!(
            parse(DELETE_CREDENTIAL, forget).unwrap(),
            Call::Vault(VaultCall::Delete {
                name: "site-api-key".to_owned(),
            })
        );
        assert_eq!(
            vault(DELETE_CREDENTIAL, forget).unwrap(),
            VaultCall::Delete {
                name: "site-api-key".to_owned(),
            }
        );
        assert!(
            vault("remember", "{}").is_err(),
            "a Vault parse names a Vault tool"
        );
    }

    #[test]
    fn a_vault_request_carries_its_template_schema_and_defaults() {
        let ssh = serde_json::json!({
            "label": "Bastion",
            "purpose": "Reach the staging host",
            "kind": "secret",
            "name": "prod-bastion",
            "template": "ssh",
            "defaults": {"host": "10.0.1.5", "port": 22},
        });
        let expected = VaultCall::Request {
            label: "Bastion".to_owned(),
            purpose: "Reach the staging host".to_owned(),
            kind: VaultKind::Secret,
            name: Some("prod-bastion".to_owned()),
            replace: false,
            ephemeral_only: false,
            template: Some(VaultTemplate::Ssh),
            schema: None,
            defaults: Some(BTreeMap::from([
                ("host".to_owned(), serde_json::json!("10.0.1.5")),
                ("port".to_owned(), serde_json::json!(22)),
            ])),
        };
        assert_eq!(
            parse(REQUEST_CREDENTIAL, &ssh.to_string()).unwrap(),
            Call::Vault(expected.clone())
        );
        assert_eq!(
            vault(REQUEST_CREDENTIAL, &ssh.to_string()).unwrap(),
            expected
        );

        // A custom entry declares its own flat JSON Schema.
        let custom = serde_json::json!({
            "label": "Registry",
            "purpose": "Pull the release",
            "kind": "secret",
            "name": "registry",
            "template": "custom",
            "schema": {
                "type": "object",
                "fields": [
                    {"key": "host", "type": "string", "title": "Host", "format": "uri"},
                    {"key": "token", "type": "string", "title": "Token", "x-secret": true},
                ],
                "required": ["host", "token"],
            },
        });
        let schema = VaultSchema::new(
            vec![
                VaultFieldSpec {
                    format: Some(neha::vault::VaultFieldFormat::Uri),
                    ..VaultFieldSpec::text("host", "Host")
                },
                VaultFieldSpec::secret_text("token", "Token"),
            ],
            vec!["host".to_owned(), "token".to_owned()],
        );
        assert_eq!(
            vault(REQUEST_CREDENTIAL, &custom.to_string()).unwrap(),
            VaultCall::Request {
                label: "Registry".to_owned(),
                purpose: "Pull the release".to_owned(),
                kind: VaultKind::Secret,
                name: Some("registry".to_owned()),
                replace: false,
                ephemeral_only: false,
                template: Some(VaultTemplate::Custom),
                schema: Some(schema),
                defaults: None,
            }
        );

        // The loop keeps both when they travel together: refusing that pair is
        // the Space's business rule, not the parser's.
        let both = serde_json::json!({
            "label": "x",
            "purpose": "y",
            "kind": "secret",
            "name": "n",
            "template": "login",
            "schema": {
                "type": "object",
                "fields": [{"key": "value", "type": "string", "title": "Value", "x-secret": true}],
                "required": ["value"],
            },
        });
        assert!(matches!(
            parse(REQUEST_CREDENTIAL, &both.to_string()).unwrap(),
            Call::Vault(VaultCall::Request {
                template: Some(VaultTemplate::Login),
                schema: Some(_),
                ..
            })
        ));

        // A template the build does not know, a malformed schema, and a
        // defaults list are refusals the Space reads as an answer.
        for arguments in [
            r#"{"label":"x","purpose":"y","kind":"secret","name":"n","template":"password"}"#,
            r#"{"label":"x","purpose":"y","kind":"secret","name":"n","schema":{"type":"list"}}"#,
            r#"{"label":"x","purpose":"y","kind":"secret","name":"n","schema":{"type":"object","fields":[{"key":"v","type":"string","title":"V"}],"extra":true}}"#,
            r#"{"label":"x","purpose":"y","kind":"secret","name":"n","defaults":["host"]}"#,
        ] {
            assert!(parse(REQUEST_CREDENTIAL, arguments).is_err(), "{arguments}");
        }
    }

    #[test]
    fn the_vault_request_schema_advertises_its_shapes() {
        let spec = specs()
            .into_iter()
            .find(|spec| spec.name == REQUEST_CREDENTIAL)
            .expect("a request_credential schema");
        let properties = &spec.parameters["properties"];
        assert_eq!(
            properties["template"]["enum"],
            serde_json::json!(["secret", "ssh", "login", "database", "contact", "custom"])
        );
        let field = &properties["schema"]["properties"]["fields"]["items"];
        assert_eq!(
            field["properties"]["x-secret"]["type"], "boolean",
            "a custom field declares whether its value is secret"
        );
        assert_eq!(
            field["required"],
            serde_json::json!(["key", "title", "type"]),
            "a custom field names its key"
        );
        assert_eq!(properties["defaults"]["type"], "object");
        assert_eq!(properties["ephemeral_only"]["type"], "boolean");
        assert_eq!(
            field["properties"]["format"]["enum"],
            serde_json::json!(["uri", "email", "multiline", "one_time_code"])
        );
        assert_eq!(
            spec.parameters["required"],
            serde_json::json!(["label", "purpose"]),
            "kind defaults to secret and name is optional for ephemeral_only requests"
        );
    }

    #[test]
    fn ephemeral_only_and_blind_secret_typing_calls_parse_strictly() {
        let otp = serde_json::json!({
            "label": "Amazon verification code",
            "purpose": "Enter the 6-digit code sent to your phone.",
            "ephemeral_only": true,
            "schema": {
                "type": "object",
                "fields": [
                    {
                        "key": "code",
                        "title": "Verification code",
                        "type": "string",
                        "format": "one_time_code",
                        "x-secret": true
                    }
                ],
                "required": ["code"]
            }
        });
        assert!(matches!(
            parse(REQUEST_CREDENTIAL, &otp.to_string()).unwrap(),
            Call::Vault(VaultCall::Request {
                kind: VaultKind::Secret,
                name: None,
                ephemeral_only: true,
                schema: Some(_),
                ..
            })
        ));
        // Non-ephemeral requests still require `name`.
        assert!(
            parse(
                REQUEST_CREDENTIAL,
                r#"{"label":"API key","purpose":"Call API"}"#
            )
            .is_err()
        );
        // `screen_act` parses `type_secret` into a Space-resolved ScreenStep.
        let batch = parse(
            SCREEN_ACT,
            r#"{"actions":[{"kind":"left_click","x":120,"y":240},{"kind":"type_secret","entry":"amazon-login","field":"password"}]}"#,
        )
        .unwrap();
        assert!(matches!(
            batch,
            Call::Space(SpaceCall::ScreenAct(ScreenBatch { commands, .. }))
                if commands.len() == 2
                    && matches!(
                        &commands[1],
                        super::ScreenStep::TypeSecret { entry, field }
                            if entry == "amazon-login" && field.as_deref() == Some("password")
                    )
        ));
        // `app_type_secret` parses target, entry, and optional field.
        let app = parse(
            super::APP_TYPE_SECRET,
            r#"{"target":"e42","entry":"amazon-login","field":"password"}"#,
        )
        .unwrap();
        assert!(matches!(
            app,
            Call::Space(SpaceCall::AppTypeSecret { target, entry, field })
                if target == "e42" && entry == "amazon-login" && field.as_deref() == Some("password")
        ));
        // Reject missing or empty entry on secret typing tools.
        assert!(
            parse(
                SCREEN_ACT,
                r#"{"actions":[{"kind":"type_secret","entry":"  "}]}"#
            )
            .is_err()
        );
        assert!(parse(super::APP_TYPE_SECRET, r#"{"target":"e42","entry":""}"#).is_err());
    }

    #[test]
    fn a_vault_call_keeps_its_schema() {
        // Every Vault tool refuses a field it does not declare, and a request
        // refuses an unknown kind. The Space reads the refusal as the answer.
        assert!(
            parse(
                REQUEST_CREDENTIAL,
                r#"{"label":"x","purpose":"y","kind":"password","name":"n"}"#
            )
            .is_err()
        );
        assert!(
            parse(
                REQUEST_CREDENTIAL,
                r#"{"label":"x","purpose":"y","kind":"secret"}"#
            )
            .is_err()
        );
        assert!(
            parse(
                REQUEST_CREDENTIAL,
                r#"{"label":"x","purpose":"y","kind":"secret","name":"n","surprise":1}"#
            )
            .is_err()
        );
        assert!(
            parse(
                REQUEST_CREDENTIAL,
                r#"{"label":"x","purpose":"y","kind":"secret","name":"n","replace":"yes"}"#
            )
            .is_err()
        );
        assert!(parse(LIST_CREDENTIALS, r#"{"name":"n"}"#).is_err());
        assert!(parse(LIST_CREDENTIALS, "not json").is_err());
        assert!(parse(DELETE_CREDENTIAL, "{}").is_err());
        assert!(parse(DELETE_CREDENTIAL, r#"{"name":1}"#).is_err());
    }

    #[test]
    fn a_vault_answer_names_the_entries() {
        assert_eq!(
            request_output("site-api-key"),
            "Saved the Vault entry \"site-api-key\". Its value never enters this conversation."
        );
        assert_eq!(list_output(&[]), "The Vault holds no entry you may use.");

        // An entry with no template is the single-value secret entry, and its
        // name derives its variable.
        let legacy = ListedCredential {
            name: "site-api-key".to_owned(),
            label: "Deploy key".to_owned(),
            template: None,
            hint: "Push the release".to_owned(),
            values: BTreeMap::new(),
            variables: vec![VaultVariable {
                field: "value".to_owned(),
                variable: "SITE_API_KEY".to_owned(),
                file: false,
            }],
        };
        // The listing renders values by key and delivery by variable, whatever
        // order the Space collected them in.
        let ssh = ListedCredential {
            name: "prod-bastion".to_owned(),
            label: "Production bastion".to_owned(),
            template: Some(VaultTemplate::Ssh),
            hint: "Reach the staging host".to_owned(),
            values: BTreeMap::from([
                ("username".to_owned(), serde_json::json!("ubuntu")),
                ("host".to_owned(), serde_json::json!("10.0.1.5")),
                ("port".to_owned(), serde_json::json!(22)),
            ]),
            variables: vec![
                VaultVariable {
                    field: "private_key".to_owned(),
                    variable: "PROD_BASTION_PRIVATE_KEY_FILE".to_owned(),
                    file: true,
                },
                VaultVariable {
                    field: "passphrase".to_owned(),
                    variable: "PROD_BASTION_PASSPHRASE".to_owned(),
                    file: false,
                },
            ],
        };
        assert_eq!(
            list_output(&[legacy.clone(), ssh.clone()]),
            concat!(
                "The Vault holds these entries you may use:\n",
                "- site-api-key (secret): Deploy key — Push the release\n",
                "  env: SITE_API_KEY\n",
                "- prod-bastion (ssh): Production bastion — Reach the staging host\n",
                "  values: host=\"10.0.1.5\", port=22, username=\"ubuntu\"\n",
                "  env: PROD_BASTION_PASSPHRASE\n",
                "  file_env: PROD_BASTION_PRIVATE_KEY_FILE",
            )
        );
        // A label and a hint are each optional; a missing one leaves no
        // dangling separator.
        let entry = |label: &str, hint: &str| ListedCredential {
            name: "entry".to_owned(),
            label: label.to_owned(),
            hint: hint.to_owned(),
            ..ListedCredential::default()
        };
        let header = "The Vault holds these entries you may use:";
        assert_eq!(
            list_output(&[entry("Title", "Use it")]),
            format!("{header}\n- entry (secret): Title — Use it")
        );
        assert_eq!(
            list_output(&[entry("", "Use it")]),
            format!("{header}\n- entry (secret): Use it")
        );
        assert_eq!(
            list_output(&[entry("Title", "")]),
            format!("{header}\n- entry (secret): Title")
        );
        assert_eq!(
            list_output(&[entry("", "")]),
            format!("{header}\n- entry (secret)")
        );
        assert_eq!(
            granted_output(&legacy),
            concat!(
                "The Vault entry \"site-api-key\" is saved and authorized.\n",
                "env: SITE_API_KEY\n",
                "Its secret values never enter this conversation.",
            )
        );
        assert_eq!(
            granted_output(&ssh),
            concat!(
                "The Vault entry \"prod-bastion\" is saved and authorized.\n",
                "values: host=\"10.0.1.5\", port=22, username=\"ubuntu\"\n",
                "env: PROD_BASTION_PASSPHRASE\n",
                "file_env: PROD_BASTION_PRIVATE_KEY_FILE\n",
                "Its secret values never enter this conversation.",
            )
        );
    }

    #[test]
    fn the_process_tools_are_offered_and_bounded() {
        let declared = specs();
        // Every Run pays for these five schemas in its prompt. Keep their
        // combined wire size small: the descriptions say what the Model needs
        // and leave the platform detail to the user docs.
        let costs: Vec<(&str, usize)> = declared
            .iter()
            .filter(|spec| PROCESS_NAMES.contains(&spec.name.as_str()))
            .map(|spec| {
                (
                    spec.name.as_str(),
                    serde_json::to_string(spec)
                        .expect("a schema serializes")
                        .len(),
                )
            })
            .collect();
        let cost: usize = costs.iter().map(|(_, size)| size).sum();
        assert!(
            cost <= 3_100,
            "the five process schemas cost {cost} characters: {costs:?}"
        );
        for name in PROCESS_NAMES {
            assert!(
                declared.iter().any(|spec| spec.name == *name),
                "{name} is offered"
            );
        }
        let start = parse(
            PROCESS_START,
            r#"{"command":"npm run dev","cwd":"worktrees/feat","pty":true}"#,
        )
        .unwrap();
        let Call::Process(neha::computer::ProcessCall::Start {
            cwd, pty, wait_ms, ..
        }) = start
        else {
            panic!("a start parses");
        };
        assert_eq!(cwd.as_deref(), Some("worktrees/feat"));
        assert!(pty, "the terminal flag reaches the call");
        assert_eq!(wait_ms, 1_000, "a start waits one second by default");
        assert!(
            parse(PROCESS_START, r#"{"command":"ls","cwd":"  "}"#).is_err(),
            "a blank cwd is refused"
        );
        // A wait over the cap is clamped, never refused for a legal call.
        let read = parse(
            PROCESS_READ,
            r#"{"session_id":"process-1","wait_ms":600000,"wait_for_exit":true}"#,
        )
        .unwrap();
        let Call::Process(neha::computer::ProcessCall::Read {
            wait_ms,
            wait_for_exit,
            ..
        }) = read
        else {
            panic!("a read parses");
        };
        assert_eq!(wait_ms, MAX_PROCESS_WAIT_MS);
        assert!(wait_for_exit);
        // A write is text or one signal, exactly.
        assert!(
            parse(
                PROCESS_WRITE,
                r#"{"session_id":"process-1","input":"yes\n","signal":"interrupt"}"#
            )
            .is_err(),
            "a write cannot carry both"
        );
        assert!(
            parse(PROCESS_WRITE, r#"{"session_id":"process-1"}"#).is_err(),
            "a write needs text or a signal"
        );
        let signal = parse(
            PROCESS_WRITE,
            r#"{"session_id":"process-1","signal":"eof"}"#,
        );
        assert!(signal.is_ok(), "{signal:?}");
        // Bounds a refusal can name.
        let long = "x".repeat(MAX_PROCESS_INPUT_BYTES + 1);
        let oversized = parse(
            PROCESS_WRITE,
            &serde_json::json!({"session_id": "process-1", "input": long}).to_string(),
        );
        assert!(oversized.is_err(), "an oversized write is refused");
        assert!(
            parse(PROCESS_READ, r#"{"session_id":""}"#).is_err(),
            "a read needs a session"
        );
        let list = parse(PROCESS_LIST, "{}");
        assert!(matches!(
            list,
            Ok(Call::Process(neha::computer::ProcessCall::List))
        ));
        let stop = parse(PROCESS_STOP, r#"{"session_id":"process-1"}"#);
        assert!(stop.is_ok(), "{stop:?}");
        // The optional target Computer travels beside the call, not inside it.
        let targeted = parse(
            PROCESS_START,
            r#"{"computer":"cmp_1","command":"make","wait_ms":0}"#,
        );
        assert!(targeted.is_ok(), "{targeted:?}");
    }

    #[test]
    fn a_background_start_carries_its_ownership_hints_and_watch() {
        let start = parse(
            PROCESS_START,
            r#"{"command":"codex exec build","pty":true,"background":true,"label":"Codex build","watch_idle_secs":30,"watch_max_secs":900}"#,
        )
        .unwrap();
        let Call::Process(neha::computer::ProcessCall::Start {
            background,
            label,
            notify_on_exit,
            watch_idle_secs,
            watch_max_secs,
            ..
        }) = start
        else {
            panic!("a background start parses");
        };
        assert!(background);
        assert_eq!(label.as_deref(), Some("Codex build"));
        assert!(
            notify_on_exit,
            "a background process notifies its Conversation by default"
        );
        assert_eq!(watch_idle_secs, Some(30));
        assert_eq!(watch_max_secs, Some(900));

        // A Run-bound start never notifies on exit and never carries a watch:
        // both belong to a background session that outlives its Run.
        for arguments in [
            r#"{"command":"make","notify_on_exit":true}"#,
            r#"{"command":"make","watch_idle_secs":10}"#,
            r#"{"command":"make","watch_max_secs":600}"#,
        ] {
            assert!(
                parse(PROCESS_START, arguments).is_err(),
                "a Run-bound start refuses background-only arguments: {arguments}"
            );
        }

        // A start's watch has no armed watch to disarm, so the schema's lower
        // bound is a refusal, not a clamp.
        for secs in [0, 1, 4, 301] {
            let arguments = serde_json::json!({
                "command": "make",
                "background": true,
                "watch_idle_secs": secs,
            })
            .to_string();
            assert!(
                parse(PROCESS_START, &arguments).is_err(),
                "a start refuses watch_idle_secs {secs}"
            );
        }
        for secs in [MIN_PROCESS_WATCH_IDLE_SECS, MAX_PROCESS_WATCH_IDLE_SECS] {
            let arguments = serde_json::json!({
                "command": "make",
                "background": true,
                "watch_idle_secs": secs,
            })
            .to_string();
            let start = parse(PROCESS_START, &arguments).expect("a legal window parses");
            let Call::Process(neha::computer::ProcessCall::Start {
                watch_idle_secs, ..
            }) = start
            else {
                panic!("a start parses");
            };
            assert_eq!(watch_idle_secs, Some(secs));
        }
        // An upper bound without a window would silently do nothing.
        assert!(
            parse(
                PROCESS_START,
                r#"{"command":"make","background":true,"watch_max_secs":600}"#
            )
            .is_err(),
            "watch_max_secs needs watch_idle_secs"
        );
    }

    #[test]
    fn a_process_label_drops_control_and_bidi_text() {
        let start = parse(
            PROCESS_START,
            &serde_json::json!({
                "command": "sleep 1",
                "background": true,
                "label": "a\u{202e}b\u{0007}c",
            })
            .to_string(),
        )
        .unwrap();
        let Call::Process(neha::computer::ProcessCall::Start { label, .. }) = start else {
            panic!("a start parses");
        };
        assert_eq!(label.as_deref(), Some("abc"));
        // A label of only invisible characters is no label at all.
        let blank = parse(
            PROCESS_START,
            r#"{"command":"sleep 1","background":true,"label":"\u0007\u202e"}"#,
        )
        .unwrap();
        let Call::Process(neha::computer::ProcessCall::Start { label, .. }) = blank else {
            panic!("a start parses");
        };
        assert_eq!(label, None);
        // The bound is characters, and it truncates instead of refusing.
        let long = "é".repeat(MAX_PROCESS_LABEL_CHARS + 10);
        let start = parse(
            PROCESS_START,
            &serde_json::json!({"command": "sleep 1", "background": true, "label": long})
                .to_string(),
        )
        .unwrap();
        let Call::Process(neha::computer::ProcessCall::Start { label, .. }) = start else {
            panic!("a start parses");
        };
        assert_eq!(
            label.as_deref().map(|label| label.chars().count()),
            Some(MAX_PROCESS_LABEL_CHARS)
        );
    }

    #[test]
    fn a_screen_read_names_no_cursor_and_returns_at_once_when_rearming() {
        let screen = parse(
            PROCESS_READ,
            r#"{"session_id":"process-1","view":"screen","watch_idle_secs":20}"#,
        )
        .unwrap();
        let Call::Process(neha::computer::ProcessCall::Read {
            view,
            wait_ms,
            watch_idle_secs,
            stdout_cursor,
            ..
        }) = screen
        else {
            panic!("a screen read parses");
        };
        assert_eq!(view, neha::computer::ProcessReadView::Screen);
        assert_eq!(stdout_cursor, 0);
        assert_eq!(watch_idle_secs, Some(20));
        assert_eq!(wait_ms, 0, "arming a watch answers at once");
        assert!(
            parse(
                PROCESS_READ,
                r#"{"session_id":"process-1","view":"screen","stdout_cursor":10}"#
            )
            .is_err(),
            "a screen read cannot name a cursor"
        );
        assert!(
            parse(
                PROCESS_READ,
                r#"{"session_id":"process-1","view":"screen","wait_for_exit":true}"#
            )
            .is_err(),
            "a screen read cannot wait for exit"
        );
        assert!(
            parse(PROCESS_READ, r#"{"session_id":"process-1","view":"raw"}"#).is_err(),
            "the view is stream or screen"
        );
        // Zero disarms; it is not clamped up to the floor.
        let disarm = parse(
            PROCESS_READ,
            r#"{"session_id":"process-1","view":"screen","watch_idle_secs":0}"#,
        )
        .unwrap();
        let Call::Process(neha::computer::ProcessCall::Read {
            watch_idle_secs, ..
        }) = disarm
        else {
            panic!("a disarm parses");
        };
        assert_eq!(watch_idle_secs, Some(0));
    }

    #[test]
    fn the_target_computer_is_not_part_of_the_action() {
        // The target travels beside the action for the Space's router; each
        // tool parses the arguments it always parsed.
        for (name, arguments) in [
            (SHELL, r#"{"computer":"cmp_1","command":"pwd"}"#),
            (READ_FILE, r#"{"computer":"cmp_1","path":"/tmp/a"}"#),
            (
                WRITE_FILE,
                r#"{"computer":"cmp_1","path":"/tmp/a","content":"x"}"#,
            ),
            (LIST_FILES, r#"{"computer":"cmp_1","path":"/tmp"}"#),
        ] {
            assert!(action(name, arguments).is_ok(), "{name}");
        }
        let script = parse(
            RUN_SKILL_SCRIPT,
            r#"{"computer":"cmp_1","skill":"s","script":"a.sh","arguments":[]}"#,
        );
        assert!(script.is_ok(), "{script:?}");
        // A tool that does not take a target keeps refusing the extra key.
        assert!(action(APP_NAMES[0], r#"{"computer":"cmp_1"}"#).is_err());
        assert!(action(SCREENSHOT, r#"{"computer":"cmp_1"}"#).is_err());
        assert!(action(REQUEST_TAKEOVER, r#"{"computer":"cmp_1","reason":"x"}"#).is_err());
    }

    #[test]
    fn built_in_tool_names_are_unique_snake_case_and_never_alias_mcp() {
        let mut all_names = std::collections::BTreeSet::new();
        for name in NAMES
            .iter()
            .copied()
            .chain(super::SUBAGENT_NAMES.iter().copied())
            .chain(std::iter::once(REQUEST_TAKEOVER))
        {
            assert!(
                all_names.insert(name),
                "duplicate built-in tool name: {name}"
            );
            assert!(!name.is_empty(), "empty built-in tool name");
            assert!(
                !name.starts_with("mcp_"),
                "built-in tool must not use mcp_ prefix: {name}"
            );
            assert!(
                name.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    && name.as_bytes()[0].is_ascii_lowercase(),
                "built-in tool must be lowercase snake_case: {name}"
            );
        }
        // Every sub-table and offered ToolSpec must belong to the registered set.
        for group in [
            super::SCREEN_NAMES.as_slice(),
            super::BROWSER_NAMES.as_slice(),
            super::APP_NAMES.as_slice(),
            super::PROCESS_NAMES,
            super::SUBAGENT_NAMES,
            super::SPACE_MANAGEMENT_NAMES.as_slice(),
            super::RECORD_NAMES.as_slice(),
            super::CREDENTIAL_NAMES.as_slice(),
            super::AUTOMATION_NAMES.as_slice(),
            super::GROUP_NAMES.as_slice(),
            super::CANVAS_NAMES.as_slice(),
        ] {
            for name in group {
                assert!(
                    all_names.contains(name),
                    "tool missing from registered built-in set: {name}"
                );
            }
        }
        for spec in super::specs()
            .into_iter()
            .chain(super::screen_specs())
            .chain(super::browser_specs())
            .chain(super::app_specs())
            .chain(super::subagent_specs())
            .chain(super::multi_computer_specs())
            .chain(super::space_management_specs())
            .chain(super::automation_specs())
            .chain(std::iter::once(super::load_tools_spec()))
            .chain(std::iter::once(super::takeover_spec()))
            .chain(std::iter::once(super::present_action_spec()))
        {
            assert!(
                all_names.contains(spec.name.as_str()),
                "offered ToolSpec missing from registered built-in set: {}",
                spec.name
            );
        }
    }
}

#[cfg(test)]
mod library_tests {
    use neha::id::Id;
    use serde_json::json;

    use super::{
        AUTOMATION_CREATE, AUTOMATION_UPDATE, Call, DEFAULT_LIBRARY_RESULTS, LIBRARY_SEARCH,
        LibraryKind, LibrarySearchCall, MAX_HISTORY_QUERY_BYTES, MAX_LIBRARY_RESULTS, MemoryCall,
        NAMES, RECORD_NAMES, SpaceCall, StandingWorkCall, is_memory, parse, specs,
    };

    /// Parses a library search that must be accepted, and keeps its call.
    fn library_call(arguments: serde_json::Value) -> LibrarySearchCall {
        let Call::Memory(MemoryCall::LibrarySearch(call)) =
            parse(LIBRARY_SEARCH, &arguments.to_string()).expect("a library search call")
        else {
            panic!("a library search call is a memory read");
        };

        call
    }

    #[test]
    fn library_search_is_declared_strict_and_runs_as_a_record_call() {
        let spec = specs()
            .into_iter()
            .find(|spec| spec.name == LIBRARY_SEARCH)
            .expect("library_search has a schema");
        let parameters = &spec.parameters;
        assert_eq!(
            parameters["additionalProperties"], false,
            "library_search refuses a field it does not declare"
        );
        assert_eq!(
            parameters["properties"]["kind"]["enum"],
            json!(["all", "file", "page"])
        );
        assert_eq!(parameters["properties"]["limit"]["minimum"], 1);
        assert_eq!(
            parameters["properties"]["limit"]["maximum"],
            MAX_LIBRARY_RESULTS
        );
        assert_eq!(
            parameters["properties"]["query"]["maxLength"],
            MAX_HISTORY_QUERY_BYTES
        );
        assert!(
            parameters.get("required").is_none(),
            "every argument is optional"
        );
        // The tool carries its own usage guidance, so no prompt has to: it
        // reads names and titles only and hands content reading to the
        // Computer.
        assert!(
            spec.description.contains("Metadata only"),
            "{}",
            spec.description
        );
        assert!(
            spec.description
                .contains("this Conversation or Board's Library")
                && spec.description.contains("reference Files"),
            "the description names the current container's Library: {}",
            spec.description
        );
        assert!(
            spec.description.contains("shared Group or Board")
                && spec.description.contains("OwnerOnly/People"),
            "the description states the shared-container Page boundary: {}",
            spec.description
        );
        assert!(spec.description.contains("`neha file get`"));
        assert!(spec.description.contains("`neha page get`"));
        assert!(
            NAMES.contains(&LIBRARY_SEARCH),
            "library_search is a built-in tool"
        );
        assert!(
            RECORD_NAMES.contains(&LIBRARY_SEARCH),
            "library_search runs as a Record call"
        );
        assert!(is_memory(LIBRARY_SEARCH));
    }

    #[test]
    fn a_library_search_defaults_and_keeps_its_filters() {
        assert_eq!(
            library_call(json!({})),
            LibrarySearchCall {
                query: String::new(),
                kind: LibraryKind::All,
                limit: DEFAULT_LIBRARY_RESULTS,
            }
        );
        assert_eq!(
            library_call(json!({"query": "  Q3\tReport  ", "kind": "page", "limit": 3})),
            LibrarySearchCall {
                query: "Q3\tReport".to_owned(),
                kind: LibraryKind::Page,
                limit: 3,
            }
        );
        assert_eq!(
            library_call(json!({"query": "   "})).query,
            "",
            "a blank query lists the recent items"
        );
        assert_eq!(
            library_call(json!({"kind": "file"})).kind,
            LibraryKind::File
        );
        assert_eq!(
            library_call(json!({"query": "x".repeat(MAX_HISTORY_QUERY_BYTES)}))
                .query
                .len(),
            MAX_HISTORY_QUERY_BYTES,
            "a query at the bound is accepted"
        );
    }

    #[test]
    fn a_library_search_refuses_what_it_does_not_declare() {
        for arguments in [
            json!({"limit": 0}),
            json!({"limit": MAX_LIBRARY_RESULTS + 1}),
            json!({"limit": -1}),
            json!({"limit": 2.5}),
            json!({"limit": "10"}),
            json!({"kind": "pages"}),
            json!({"kind": "ALL"}),
            json!({"query": 7}),
            json!({"chat": "a chat"}),
            json!({"before_seq": 5}),
            json!({"query": format!("before{}after", '\0')}),
            json!({"query": "x".repeat(MAX_HISTORY_QUERY_BYTES + 1)}),
        ] {
            assert!(
                parse(LIBRARY_SEARCH, &arguments.to_string()).is_err(),
                "{arguments}"
            );
        }
        for arguments in ["not json", "null", "", "{"] {
            assert!(parse(LIBRARY_SEARCH, arguments).is_err(), "{arguments}");
        }
    }

    #[test]
    fn an_automation_workdays_trigger_parses_and_is_advertised() {
        let when = serde_json::json!({
            "kind": "schedule",
            "workdays": {"calendar": "CN", "time": "07:30"},
        });
        let create = serde_json::json!({
            "name": "workday reminder",
            "when": when,
            "prompt": "Plan the lessons.",
        })
        .to_string();
        let Call::Space(SpaceCall::StandingWork(StandingWorkCall::Create {
            when: neha::record::StandingTrigger::Schedule(schedule),
            ..
        })) = parse(AUTOMATION_CREATE, &create).unwrap()
        else {
            panic!("an Automation create call");
        };
        assert_eq!(
            schedule.workdays,
            Some(neha::record::StandingWorkdays {
                calendar: "CN".to_owned(),
                time: "07:30".to_owned(),
            })
        );

        let work = Id::new();
        let update = serde_json::json!({"work": work, "trigger": when}).to_string();
        let Call::Space(SpaceCall::StandingWork(StandingWorkCall::Update(change))) =
            parse(AUTOMATION_UPDATE, &update).unwrap()
        else {
            panic!("an Automation update call");
        };
        assert_eq!(
            change.trigger,
            Some(neha::record::StandingTrigger::Schedule(
                neha::record::StandingSchedule {
                    workdays: Some(neha::record::StandingWorkdays {
                        calendar: "CN".to_owned(),
                        time: "07:30".to_owned(),
                    }),
                    ..neha::record::StandingSchedule::default()
                }
            ))
        );

        for bad in [
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "XX", "time": "07:30"}}),
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "CN", "time": "7:30"}}),
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "CN", "time": "07:30"}, "daily": {"time": "07:30"}}),
        ] {
            let create = serde_json::json!({"name": "bad", "when": bad, "prompt": "x"}).to_string();
            assert!(parse(AUTOMATION_CREATE, &create).is_err(), "{bad}");
        }

        let specs = super::automation_specs();
        let create = specs
            .iter()
            .find(|spec| spec.name == AUTOMATION_CREATE)
            .expect("the automation_create schema");
        assert!(
            create.description.contains("space_paused: true"),
            "the create description tells the Bot to relay a paused Space: {}",
            create.description
        );
        assert!(
            create.description.len() < 500,
            "the create description stays short: {}",
            create.description.len()
        );
        let workdays =
            &create.parameters["properties"]["when"]["oneOf"][0]["properties"]["workdays"];
        assert_eq!(workdays["properties"]["calendar"]["const"], "CN");
        assert_eq!(
            workdays["properties"]["time"]["pattern"],
            "^(?:[01][0-9]|2[0-3]):[0-5][0-9]$"
        );
        let update = specs
            .iter()
            .find(|spec| spec.name == AUTOMATION_UPDATE)
            .expect("the automation_update schema");
        assert_eq!(
            update.parameters["properties"]["trigger"]["oneOf"][0]["properties"]["workdays"]["properties"]
                ["calendar"]["const"],
            "CN"
        );
    }
}
