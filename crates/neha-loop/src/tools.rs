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

use neha::computer::{
    Action, DEFAULT_TIMEOUT, MAX_COMMAND_BYTES, MAX_READ_LIMIT, MAX_WAIT, MAX_WRITE_BYTES,
    ScreenCommand,
};
use neha::record::{ActionCardInput, QuestionField, QuestionInput, ViewCardInput};
use serde::Deserialize;
use serde_json::json;

use crate::model::ToolSpec;
#[cfg(test)]
use neha::record::{MAX_GROUP_CANVAS_BYTES, PlanEntry, PlanState};

mod automation;
mod bot_template;
mod browser;
mod document;
mod memory;
mod present_action;
mod present_card;
mod present_task_status;
mod present_widget;
mod process;
mod screen;
mod self_containers;
mod skill_save;
mod space_management;
mod subagent;
mod task;
mod vault;
mod wake;
mod web;

pub use bot_template::{
    BOT_TEMPLATE_INSPECT, BOT_TEMPLATE_STAGE, BotTemplateToolCall, bot_template_inspect_spec,
    bot_template_specs, bot_template_stage_spec, parse_bot_template_tool,
};
pub use browser::MAX_BROWSER_ACTIONS;
pub use document::{MAX_RENDER_DPI, MIN_RENDER_DPI, document_specs};
pub use present_action::{PRESENT_ACTION, present_action_spec};
pub use present_card::{PRESENT_CARD, present_card_spec};
pub use present_task_status::{
    PRESENT_TASK_STATUS, PresentTaskStatusCall, PresentTaskStatusListItem,
    parse as parse_present_task_status, parse_value as parse_present_task_status_value,
    present_task_status_spec, present_task_status_to_value,
};
pub use present_widget::{
    PRESENT_WIDGET, PresentWidgetCall, parse_value as parse_present_widget_value,
    present_widget_spec,
};
pub use space_management::{
    AddComputerArguments, AddSshComputerArguments, BoardCanvasMode, BoardCanvasWriteArguments,
    BoardTaskArguments, ComputerGrantArguments, CreateBoardArguments, CreateGroupArguments,
    CreateInvitationArguments, InstallMcpUrlArgs, MoveBotArguments, ReadBoardArguments,
    ReadContextArguments, RouteToBoardArguments, SPACE_ADD_COMPUTER, SPACE_ADD_GROUP_MEMBER,
    SPACE_ADD_SSH_COMPUTER, SPACE_ATTENTION_SUMMARY, SPACE_CREATE_BOARD, SPACE_CREATE_BOT,
    SPACE_CREATE_GROUP, SPACE_CREATE_INVITATION, SPACE_DELETE_BOARD, SPACE_DELETE_BOT,
    SPACE_GRANT_COMPUTER, SPACE_INFO, SPACE_INSTALL_MCP_URL, SPACE_LIST_BOARDS, SPACE_LIST_BOTS,
    SPACE_LIST_CAPABILITIES, SPACE_LIST_COMPUTERS, SPACE_LIST_GROUPS, SPACE_LIST_MEMBERS,
    SPACE_MANAGEMENT_NAMES, SPACE_MOVE_BOT, SPACE_READ_BOARD, SPACE_READ_CONTEXT,
    SPACE_REMOVE_GROUP_MEMBER, SPACE_REVOKE_GROUP_GRANT, SPACE_ROUTE_TO_BOARD,
    SPACE_SET_GROUP_GRANT, SPACE_SUBSCRIBE_GROUP_BOT, SPACE_UNGRANT_COMPUTER, SPACE_UPDATE_BOARD,
    SPACE_UPDATE_BOT, SPACE_UPDATE_COMPUTER, SPACE_UPDATE_GROUP, SpaceManagementApproval,
    SpaceManagementCall, SpaceManagementRisk, UpdateBoardArguments, UpdateComputerArguments,
    UpdateGroupArguments, is_space_management, is_space_management_read,
    normalize_capability_names, space_management_always_asks, space_management_call,
    space_management_lasting_policy, space_management_lasting_scope, space_management_risk,
    space_management_rule_may_cover, space_management_specs, space_management_tool_always_asks,
    space_management_tool_never_covered,
};
pub use wake::{MAX_WAKE_DELAY_SECS, MAX_WAKE_REASON_CHARS, MIN_WAKE_DELAY_SECS, ScheduleWakeCall};
pub use web::{
    DEFAULT_WEB_FETCH_CHARS, MAX_WEB_FETCH_CHARS, MAX_WEB_QUERY_CHARS, MAX_WEB_URL_BYTES,
    WebFetchTarget, specs as web_specs, validate_web_fetch_url,
};

pub use neha::tool::{
    APP_ACT, APP_OBSERVE, APP_TYPE_SECRET, APP_WINDOWS, ASK_USER, BROWSER_ACT, BROWSER_NAMES,
    BROWSER_NAVIGATE, BROWSER_SNAPSHOT, CALL_MCP_TOOL, CANVAS_READ, DELETE_CREDENTIAL,
    DOCUMENT_CONVERT, DOCUMENT_NAMES, DOCUMENT_RECALCULATE, DOCUMENT_RENDER, EDIT_FILE, FORGET,
    GROUP_READ, GROUP_SEARCH, LIBRARY_SEARCH, LIST_CREDENTIALS, LIST_FILES, LIST_MEMORIES,
    LOAD_TOOLS, PING_USER, PLAN, PROCESS_LIST, PROCESS_READ, PROCESS_START, PROCESS_STOP,
    PROCESS_WRITE, READ_FILE, READ_HISTORY, REMEMBER, REQUEST_CONTROL, REQUEST_CREDENTIAL,
    RUN_SKILL_SCRIPT, SCHEDULE_WAKE, SCREEN_ACT, SCREEN_NAMES, SCREENSHOT, SEARCH_HISTORY, SHELL,
    SKILL, SUBAGENT_LIST, SUBAGENT_NAMES, SUBAGENT_SEND, SUBAGENT_SPAWN, SUBAGENT_STOP, TASK_LIST,
    WEB_FETCH, WEB_SEARCH, WRITE_FILE, clears_observation, is_browser, is_document,
    is_document_convert, is_document_recalculate, is_document_render, is_screen, is_subagent,
    observes_screen, observes_screen_result,
};

pub use automation::{
    AUTOMATION_CREATE, AUTOMATION_DELETE, AUTOMATION_LIST, AUTOMATION_NAMES, AUTOMATION_PAUSE,
    AUTOMATION_RUN, AUTOMATION_UPDATE, AutomationCall, automation_specs, automation_specs_with,
};
pub use browser::{BrowserBatch, BrowserStep};
pub use memory::{
    CANVAS_EDIT, CANVAS_NAMES, CanvasEditCall, DEFAULT_GROUP_MATCHES, DEFAULT_GROUP_MESSAGES,
    DEFAULT_GROUP_THREADS, DEFAULT_HISTORY_MESSAGES, DEFAULT_HISTORY_RESULT_BYTES,
    DEFAULT_LIBRARY_RESULTS, GROUP_NAMES, GroupReadCall, GroupSearchCall, HistoryAuthor,
    LibraryKind, LibrarySearchCall, MAX_GROUP_MATCHES, MAX_GROUP_MESSAGES, MAX_GROUP_THREADS,
    MAX_HISTORY_CALL_ID_BYTES, MAX_HISTORY_MESSAGES, MAX_HISTORY_QUERY_BYTES,
    MAX_HISTORY_RESULT_BYTES, MAX_HISTORY_TERMS, MAX_LIBRARY_RESULTS, MemoryCall, PlanCall,
    ReadHistoryCall, SearchHistoryCall, canvas_edit_spec, plan_output,
};
pub use process::{
    DEFAULT_PROCESS_WATCH_MAX_SECS, MAX_BACKGROUND_PROCESS_WAIT_MS, MAX_PROCESS_INPUT_BYTES,
    MAX_PROCESS_LABEL_CHARS, MAX_PROCESS_SESSION_BYTES, MAX_PROCESS_START_WAIT_MS,
    MAX_PROCESS_WAIT_MS, MAX_PROCESS_WATCH_IDLE_SECS, MAX_PROCESS_WATCH_MAX_SECS,
    MIN_PROCESS_WATCH_IDLE_SECS, MIN_PROCESS_WATCH_MAX_SECS, PROCESS_NAMES,
};
pub use screen::{ScreenBatch, ScreenStep, screen_specs};
pub use self_containers::{
    CREATE_BOARD, CREATE_GROUP, CREATE_TASK, LIST_MY_GROUPS, SELF_CONTAINER_NAMES,
    SelfContainerCall, SelfCreateBoardArguments, SelfCreateGroupArguments, SelfCreateTaskArguments,
    create_board_spec, create_group_spec, create_task_spec, is_self_container, list_my_groups_spec,
    parse_self_container, self_container_specs, self_container_write_specs,
};
pub use skill_save::{
    SKILL_SAVE, SkillSaveCall, SkillSaveScript, parse_skill_save, skill_save_spec,
};
pub use subagent::{
    MAX_SUBAGENT_PROMPT_BYTES, MAX_SUBAGENT_TITLE_BYTES, SubagentCall, subagent_specs,
};
pub use task::{
    MAX_TASK_PLAN_TASKS, PlannedTask, TASK_ATTACH, TASK_COMPLETE, TASK_CREATE, TASK_FAIL,
    TASK_PLAN, TASK_RELEASE, TASK_SET_STATE, TaskCall, task_attach_spec, task_set_state_spec,
};
pub use vault::{
    CREDENTIAL_NAMES, ListedCredential, VaultCall, granted_output, list_output, request_output,
    vault,
};

/// The largest path a file tool accepts.
const MAX_PATH_BYTES: usize = 4 * 1024;

/// The longest a `wait` tool call may wait.
const MAX_WAIT_MS: u64 = MAX_WAIT.as_millis() as u64;

pub use neha::computer::MAX_TYPE_CHARS;

/// The longest intent summary a broad built-in tool accepts, in characters.
pub const MAX_SUMMARY_CHARS: usize = 80;

/// The tool that hands work to another Bot in the same Thread.
pub const HANDOFF_TO_BOT: &str = "handoff_to_bot";

/// The tool that lists the Computers this Run may act on.
pub const LIST_COMPUTERS: &str = "list_computers";
/// The tool that copies one file between two Computers.
pub const TRANSFER_FILE: &str = "transfer_file";

/// The largest file `transfer_file` moves, in bytes.
///
/// It sits inside the channel's frame limit, so one transfer is one bounded
/// pair of frames rather than a stream the Space has to reassemble.
pub const MAX_TRANSFER_FILE_BYTES: usize = 16 * 1024 * 1024;

use self::automation::{AutomationArguments, AutomationCreateArguments};
use self::memory::{
    canvas_edit, canvas_read, forget, group_read, group_search, library_search, list, memory_specs,
    ping_user, plan, read_history, remember, search_history,
};
use self::process::{process_call, process_specs};
#[cfg(test)]
use self::screen::MAX_SCREEN_ACTIONS;
use self::screen::screen_batch;
use self::subagent::{
    SubagentListArguments, SubagentSendArguments, SubagentSpawnArguments, SubagentStopArguments,
};
use self::task::{
    DEFAULT_TASK_LIST_LIMIT, MAX_TASK_LIST_COMPLETED_SINCE_HOURS, MAX_TASK_LIST_LIMIT,
    MAX_TASK_LIST_STATES, TaskArguments, TaskAttachArguments, TaskCompleteArguments,
    TaskCreateArguments, TaskListArguments, TaskPlanArguments, TaskSetStateArguments,
    check_attach_state, check_draft_or_ready, check_settable_state, normalize_task_reason,
    normalize_task_title, task_specs,
};
use self::vault::vault_specs;

mod apps;
pub use apps::LEGACY_NAMES as LEGACY_APP_NAMES;
pub use apps::NAMES as APP_NAMES;
pub use apps::{AppBatch, AppStep};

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
/// every Bot has; the Automation and document tools load on demand through
/// `load_tools`. The retired application tool names live in
/// [`LEGACY_APP_NAMES`] and are included by [`is_builtin`] for historical
/// replay without taking slots in this current vocabulary.
pub const NAMES: [&str; 103] = [
    SHELL,
    READ_FILE,
    WRITE_FILE,
    EDIT_FILE,
    LIST_FILES,
    SKILL,
    RUN_SKILL_SCRIPT,
    HANDOFF_TO_BOT,
    TASK_CREATE,
    TASK_ATTACH,
    TASK_SET_STATE,
    TASK_COMPLETE,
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
    PING_USER,
    PLAN,
    SCHEDULE_WAKE,
    ASK_USER,
    REQUEST_CREDENTIAL,
    LIST_CREDENTIALS,
    PROCESS_START,
    PROCESS_READ,
    PROCESS_WRITE,
    PROCESS_STOP,
    PROCESS_LIST,
    PRESENT_CARD,
    PRESENT_TASK_STATUS,
    PRESENT_WIDGET,
    WEB_SEARCH,
    WEB_FETCH,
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
    SPACE_CREATE_INVITATION,
    SPACE_UPDATE_COMPUTER,
    SPACE_INSTALL_MCP_URL,
    SCREENSHOT,
    SCREEN_ACT,
    BROWSER_NAVIGATE,
    BROWSER_SNAPSHOT,
    BROWSER_ACT,
    APP_NAMES[0],
    APP_NAMES[1],
    APP_NAMES[2],
    LOAD_TOOLS,
    CALL_MCP_TOOL,
    LIST_COMPUTERS,
    TRANSFER_FILE,
    PRESENT_ACTION,
    BOT_TEMPLATE_INSPECT,
    BOT_TEMPLATE_STAGE,
    SKILL_SAVE,
    CREATE_BOARD,
    CREATE_GROUP,
    LIST_MY_GROUPS,
    CREATE_TASK,
    DOCUMENT_NAMES[0],
    DOCUMENT_NAMES[1],
    DOCUMENT_NAMES[2],
];

/// Whether a built-in tool stays offered to a Subagent Run.
///
/// A Subagent gets ordinary work tools without the ones that address the
/// User, hold the desktop, govern the Bot, or schedule self-wakes.
#[must_use]
pub fn offered_to_subagent(name: &str) -> bool {
    match name {
        ASK_USER | PING_USER | HANDOFF_TO_BOT | REQUEST_CONTROL | PRESENT_CARD
        | PRESENT_TASK_STATUS | PRESENT_WIDGET | REMEMBER | FORGET | SCHEDULE_WAKE
        | REQUEST_CREDENTIAL | CANVAS_EDIT => false,
        _ => {
            !is_screen(name)
                && !is_automation(name)
                && !is_space_management(name)
                && !is_self_container(name)
                && !is_task(name)
        }
    }
}

/// Whether a built-in name is a Board Task operation.
pub fn is_task(name: &str) -> bool {
    matches!(
        name,
        TASK_CREATE
            | TASK_ATTACH
            | TASK_SET_STATE
            | TASK_PLAN
            | TASK_LIST
            | TASK_RELEASE
            | TASK_FAIL
            | TASK_COMPLETE
    )
}

/// The Record tools, which the loop answers itself without a Computer action.
pub const RECORD_NAMES: [&str; 11] = [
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
    PING_USER,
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

/// How safe a built-in tool is to hand back to the Model after a Space restart.
///
/// Startup recovery uses this compile-time classification to decide whether a
/// started action that never returned can be closed as `unknown` and inspected
/// by the same Run. A new built-in tool must choose a variant here; an unknown
/// name fails closed to [`RestartSafety::HighRiskPause`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartSafety {
    /// A read-only tool with no side effect. Its action can be closed as
    /// `unknown` and the Run continues, asking the Model to call it again if it
    /// still needs the result.
    ReadOnly,
    /// A routine mutating built-in tool whose effect the Model can inspect with
    /// read-only checks before continuing.
    InspectableMutating,
    /// A high-risk or unobservable tool: startup recovery must pause the Run
    /// for the User instead of continuing on its own.
    HighRiskPause,
    /// A tool the loop handles as a record operation without writing an
    /// `ActionStarted` event; recovery replays it from its own record events.
    RecordHandled,
}

/// Returns the restart safety class of a built-in tool name.
///
/// Unknown names fail closed to [`RestartSafety::HighRiskPause`]. The mapping
/// is exhaustive over [`NAMES`], [`SUBAGENT_NAMES`], [`LEGACY_APP_NAMES`],
/// [`REQUEST_CONTROL`], and [`DELETE_CREDENTIAL`]; a test keeps that true.
#[must_use]
pub fn restart_safety(name: &str) -> RestartSafety {
    match name {
        // Record operations: the loop answers them without an ActionStarted.
        REMEMBER | FORGET | LIST_MEMORIES | SEARCH_HISTORY | READ_HISTORY | GROUP_READ
        | GROUP_SEARCH | CANVAS_READ | CANVAS_EDIT | LIBRARY_SEARCH | PING_USER | PLAN
        | ASK_USER | REQUEST_CREDENTIAL | LIST_CREDENTIALS | DELETE_CREDENTIAL | SUBAGENT_SPAWN
        | SUBAGENT_LIST | SUBAGENT_STOP | SUBAGENT_SEND | LOAD_TOOLS => {
            RestartSafety::RecordHandled
        }
        // Pure read-only built-in tools (Tier 1).
        READ_FILE
        | LIST_FILES
        | PROCESS_LIST
        | PROCESS_READ
        | WEB_SEARCH
        | WEB_FETCH
        | SCREENSHOT
        | BROWSER_SNAPSHOT
        | APP_WINDOWS
        | APP_OBSERVE
        | LIST_COMPUTERS
        | SKILL
        | BOT_TEMPLATE_INSPECT
        | LIST_MY_GROUPS
        | TASK_LIST
        | AUTOMATION_LIST
        | SPACE_LIST_BOTS
        | SPACE_LIST_COMPUTERS
        | SPACE_LIST_GROUPS
        | SPACE_LIST_BOARDS
        | SPACE_READ_BOARD
        | SPACE_LIST_CAPABILITIES
        | SPACE_READ_CONTEXT
        | SPACE_INFO
        | SPACE_ATTENTION_SUMMARY
        | SPACE_LIST_MEMBERS => RestartSafety::ReadOnly,
        // Routine mutating built-in tools with observable state (Tier 2).
        SHELL
        | EDIT_FILE
        | WRITE_FILE
        | PROCESS_START
        | PROCESS_WRITE
        | PROCESS_STOP
        | BROWSER_NAVIGATE
        | DOCUMENT_RENDER
        | DOCUMENT_CONVERT
        | DOCUMENT_RECALCULATE
        | TRANSFER_FILE
        | RUN_SKILL_SCRIPT
        | SCHEDULE_WAKE
        | PRESENT_CARD
        | PRESENT_TASK_STATUS
        | PRESENT_WIDGET
        | PRESENT_ACTION
        | BOT_TEMPLATE_STAGE
        | SKILL_SAVE
        | TASK_CREATE
        | TASK_ATTACH
        | TASK_SET_STATE
        | TASK_COMPLETE
        | TASK_PLAN
        | TASK_RELEASE
        | TASK_FAIL
        | CREATE_BOARD
        | CREATE_GROUP
        | CREATE_TASK
        | AUTOMATION_CREATE
        | AUTOMATION_UPDATE
        | AUTOMATION_PAUSE
        | SPACE_CREATE_BOT
        | SPACE_UPDATE_BOT
        | SPACE_CREATE_GROUP
        | SPACE_UPDATE_GROUP
        | SPACE_SUBSCRIBE_GROUP_BOT
        | SPACE_CREATE_BOARD
        | SPACE_UPDATE_BOARD
        | SPACE_ROUTE_TO_BOARD => RestartSafety::InspectableMutating,
        // High-risk, external, or unobservable tools (Tier 3).
        CALL_MCP_TOOL
        | HANDOFF_TO_BOT
        | AUTOMATION_RUN
        | AUTOMATION_DELETE
        | REQUEST_CONTROL
        | SCREEN_ACT
        | APP_ACT
        | BROWSER_ACT
        | SPACE_DELETE_BOT
        | SPACE_DELETE_BOARD
        | SPACE_CREATE_INVITATION
        | SPACE_INSTALL_MCP_URL
        | SPACE_ADD_GROUP_MEMBER
        | SPACE_REMOVE_GROUP_MEMBER
        | SPACE_SET_GROUP_GRANT
        | SPACE_REVOKE_GROUP_GRANT
        | SPACE_GRANT_COMPUTER
        | SPACE_UNGRANT_COMPUTER
        | SPACE_ADD_COMPUTER
        | SPACE_ADD_SSH_COMPUTER
        | SPACE_MOVE_BOT
        | SPACE_UPDATE_COMPUTER
        | APP_TYPE_SECRET
        | "app_snapshot"
        | "app_click"
        | "app_type"
        | "app_set_value"
        | "app_scroll" => RestartSafety::HighRiskPause,
        _ => RestartSafety::HighRiskPause,
    }
}

/// Returns whether a tool accepts the optional `summary` argument for live
/// progress.
///
/// Only the broad built-in tools take it; [`parse`] accepts and drops the
/// field before execution, and the recording layer sanitizes the raw value.
#[must_use]
pub fn takes_summary(tool: &str) -> bool {
    matches!(
        tool,
        SHELL
            | SCREEN_ACT
            | RUN_SKILL_SCRIPT
            | TASK_COMPLETE
            | APP_WINDOWS
            | APP_OBSERVE
            | APP_ACT
            | BROWSER_ACT
    )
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

/// Returns whether a tool is the Task Status Card presentation tool.
#[must_use]
pub fn is_present_task_status(name: &str) -> bool {
    name == PRESENT_TASK_STATUS
}

/// Returns whether a tool is the inline interactive HTML widget tool.
#[must_use]
pub fn is_present_widget(name: &str) -> bool {
    name == PRESENT_WIDGET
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

/// Returns whether a tool is the on-demand conversation-Skill save tool.
///
/// `skill_save` is a Space-served operation: it asks no approval, reaches no
/// Computer, and is offered only through the built-in `skill` group to an
/// owner 1:1 Chat on an attended Run.
#[must_use]
pub fn is_skill_save(name: &str) -> bool {
    name == SKILL_SAVE
}

/// Returns whether a tool is one of the built-in public web tools.
///
/// Both are read-only tools the Space serves itself: neither reaches the
/// Computer, records a Computer Action, or becomes a lasting rule.
#[must_use]
pub fn is_web(name: &str) -> bool {
    neha::tool::is_web_tool(name)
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
pub fn is_control_request(name: &str) -> bool {
    name == REQUEST_CONTROL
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

/// Returns whether a tool invokes an on-demand MCP tool through the gateway.
#[must_use]
pub fn is_call_mcp_tool(name: &str) -> bool {
    name == CALL_MCP_TOOL
}

/// Returns whether a tool operates on an Automation.
#[must_use]
pub fn is_automation(name: &str) -> bool {
    AUTOMATION_NAMES.contains(&name)
}

/// Returns whether a tool is a Computer tool, which a lasting rule can name.
///
/// The document tools belong here too: each runs on a Computer, enters the
/// visible process view, and survives a handoff like every other Computer
/// action, even though a Run loads its schema on demand.
#[must_use]
pub fn is_computer(name: &str) -> bool {
    matches!(
        name,
        SHELL | READ_FILE | WRITE_FILE | EDIT_FILE | LIST_FILES
    ) || is_screen(name)
        || is_process(name)
        || is_document(name)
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

/// Returns the tool whose approval rules cover one Computer tool.
///
/// A managed start (`process_start`) is a shell command under the same fence,
/// so the User's `shell` rules and consent cover it. Likewise, `edit_file`
/// mutates a file under the same fence as `write_file`, so the User's
/// `write_file` rules (including existing `Ask write_file --path-prefix`
/// rules) cover both tools; each card's own tool name stays `process_start` or
/// `edit_file` so the record shows what the Bot asked for.
#[must_use]
pub fn approval_tool(name: &str) -> &str {
    match name {
        PROCESS_START => SHELL,
        EDIT_FILE => WRITE_FILE,
        _ => name,
    }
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
pub(super) fn summary_schema() -> serde_json::Value {
    json!({
        "type": "string",
        "minLength": 1,
        "maxLength": MAX_SUMMARY_CHARS,
        "description": "Provide this first as a brief plain-language phrase in the user's current language describing why you are running this call (before command/actions/script). Shown live on the user's progress bar and approval cards; never include a raw command or secret."
    })
}

/// Returns the tools every Bot has, tailored to the Run's shell family.
#[must_use]
pub fn specs_for(shell: ShellTarget) -> Vec<ToolSpec> {
    let shell_description = match shell {
        ShellTarget::Posix => format!(
            "Run a POSIX shell command in the Bot's Computer workspace. \
             Returns exit code, stdout, and stderr. {}s limit; leftover \
             background children (&/nohup/setsid) are killed on exit—use \
             process_start(background: true) for long or background work.",
            DEFAULT_TIMEOUT.as_secs()
        ),
        ShellTarget::PowerShell => format!(
            "Run a PowerShell command on the Bot's Windows Computer (PowerShell \
             syntax, not POSIX/bash). Returns exit code, stdout, and stderr. \
             {}s limit; leftover background children are killed on exit—use \
             process_start(background: true) for long or background work.",
            DEFAULT_TIMEOUT.as_secs()
        ),
        ShellTarget::Mixed => format!(
            "Run a shell command on the target Computer (PowerShell on Windows; \
             POSIX sh on Unix/Hosted/SSH). Returns exit code, stdout, and stderr. \
             {}s limit; leftover background children (&/nohup/setsid) are killed on \
             exit—use process_start(background: true) for long/background work.",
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
                    "summary": summary_schema(),
                    "command": {"type": "string", "description": shell_command_description}
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: READ_FILE.to_owned(),
            description: "Read a text or image file in the Bot's Computer workspace. Text files \
                          return line-numbered content; use offset and limit to read a line range \
                          or continue a large text file (ignored for images)."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "The path inside the workspace."},
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "1-based first line to return for text files only (omit for images). Defaults to 1."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_READ_LIMIT,
                        "description": format!("Maximum number of lines to return for text files only (1 to {MAX_READ_LIMIT}; omit for images). Defaults to {MAX_READ_LIMIT}.")
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: WRITE_FILE.to_owned(),
            description: "Write a new file, overwrite an entire file, or append to a file in the \
                          Bot's Computer workspace. For targeted changes to an existing text file, \
                          prefer edit_file."
                .to_owned(),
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
            name: EDIT_FILE.to_owned(),
            description: "Edit an existing UTF-8 text file in place by replacing exact literal \
                          text. Prefer this over write_file for targeted changes to existing \
                          files; read the file first to copy exact lines."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "The path inside the workspace. Provide `path` before `old_string` and `new_string`."
                    },
                    "old_string": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Non-empty exact literal text to replace."
                    },
                    "new_string": {
                        "type": "string",
                        "description": "Exact literal replacement text. Use an empty string to delete the match; must differ from old_string."
                    },
                    "replace_all": {
                        "type": "boolean",
                        "description": "Replace all occurrences of old_string. Defaults to false; when false, old_string must appear exactly once."
                    }
                },
                "required": ["path", "old_string", "new_string"],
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
                           When the loaded skill lists references, call again with `reference` \
                           to read one."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "The skill's name."},
                    "reference": {
                        "type": "string",
                        "description": "Optional. Omit to load the main skill body; pass an exact reference name listed by the skill (for example, `checklist.md`) to read that reference instead."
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
                    "summary": summary_schema(),
                    "skill": {"type": "string", "description": "The skill's name."},
                    "script": {"type": "string", "description": "The script's file name within the skill."},
                    "arguments": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "The arguments passed after the script."
                    }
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
    ];
    tools.extend(task_specs());
    tools.extend(memory_specs());
    tools.push(wake::spec());
    tools.push(ToolSpec {
        name: ASK_USER.to_owned(),
        description: "Ask the acting User a Question. Ask only when it changes what you do \
                      next; infer from context or memory when you can. Use options for fixed \
                      choices, or fields for a 2 to 4 item form of independent preferences, \
                      never a questionnaire; partial answers allowed. Returns text, \"skipped\", \
                      or \"expired\"."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "text": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 2000,
                    "description": "The Question or form heading the User reads."
                },
                "options": {
                    "type": "array",
                    "minItems": 2,
                    "maxItems": 6,
                    "items": {"type": "string", "minLength": 1, "maxLength": 80},
                    "description": "Fixed answers for a single question."
                },
                "multi": {
                    "type": "boolean",
                    "description": "Allow several options; true requires options."
                },
                "fields": {
                    "type": "array",
                    "minItems": 2,
                    "maxItems": 4,
                    "description": "Short form of 2 to 4 fields; exclusive with options and multi.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {
                                "type": "string",
                                "minLength": 1,
                                "maxLength": 32,
                                "description": "Unique key: lowercase letters, digits, underscores."
                            },
                            "label": {"type": "string", "minLength": 1, "maxLength": 80},
                            "kind": {
                                "type": "string",
                                "enum": ["choice", "multi_choice", "text", "boolean"]
                            },
                            "options": {
                                "type": "array",
                                "minItems": 2,
                                "maxItems": 6,
                                "items": {"type": "string", "minLength": 1, "maxLength": 80},
                                "description": "Choices for choice or multi_choice."
                            },
                            "placeholder": {
                                "type": "string",
                                "maxLength": 80,
                                "description": "Hint for text."
                            },
                            "yes_label": {
                                "type": "string",
                                "maxLength": 40,
                                "description": "Yes label for boolean."
                            },
                            "no_label": {
                                "type": "string",
                                "maxLength": 40,
                                "description": "No label for boolean."
                            }
                        },
                        "required": ["id", "label", "kind"],
                        "additionalProperties": false
                    }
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
    });
    tools.extend(vault_specs());
    tools.extend(process_specs(shell));
    tools.push(present_card_spec());
    tools.push(present_task_status_spec());
    tools.push(present_widget_spec());
    tools.extend(web::specs());
    tools
}

/// Returns the takeover request, which a run offers when its Bot has a screen
/// a User can take control of.
#[must_use]
pub fn control_request_spec() -> ToolSpec {
    ToolSpec {
        name: REQUEST_CONTROL.to_owned(),
        description: "Ask the User to take control of the screen, for a sign-in or a decision \
                      only they can make. The run waits for them; Not now continues without \
                      them."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "reason": {
                    "type": "string",
                    "maxLength": neha::record::MAX_CONTROL_REQUEST_TEXT_BYTES,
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
///
/// The document tools take it like the file tools: the Space reads the target
/// before the loop shapes the action the Computer receives.
#[must_use]
pub fn offers_computer_parameter(name: &str) -> bool {
    matches!(
        name,
        SHELL
            | READ_FILE
            | WRITE_FILE
            | EDIT_FILE
            | LIST_FILES
            | RUN_SKILL_SCRIPT
            | APP_WINDOWS
            | APP_OBSERVE
            | APP_ACT
    ) || is_process(name)
        || is_document(name)
}

/// Removes `edit_file` and the `read_file` line-window arguments when none of
/// the Run's reachable Computers advertises `file_edit_window`.
pub fn strip_file_edit_window_tools(tools: &mut Vec<ToolSpec>) {
    tools.retain(|tool| tool.name != EDIT_FILE);
    for tool in tools {
        if tool.name == READ_FILE {
            tool.description =
                "Read a text or image file in the Bot's Computer workspace.".to_owned();
            if let Some(properties) = tool
                .parameters
                .get_mut("properties")
                .and_then(serde_json::Value::as_object_mut)
            {
                properties.remove("offset");
                properties.remove("limit");
            }
        } else if tool.name == WRITE_FILE {
            tool.description =
                "Write or append to a file in the Bot's Computer workspace.".to_owned();
        }
    }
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
    let description = if APP_NAMES.contains(&spec.name.as_str()) {
        "Optional target Local Computer name or ID. Omit to use your Home Local Computer or the \
         sole granted Local Computer with app control."
    } else {
        "Optional target Computer name or ID. Omit to use your Home Computer."
    };
    properties.insert(
        "computer".to_owned(),
        json!({
            "type": "string",
            "description": description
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

/// The longest tool name, group name, or search query, in characters.
const MAX_LOAD_CHARS: usize = 200;

/// The largest pagination offset accepted by `load_tools`.
const MAX_LOAD_OFFSET: usize = 10_000;

/// The largest serialized payload `call_mcp_tool` accepts for target MCP arguments.
pub const MAX_MCP_GATEWAY_ARGS_BYTES: usize = 256 * 1024;

/// The maximum JSON nesting depth `call_mcp_tool` accepts for target MCP arguments.
pub const MAX_MCP_GATEWAY_DEPTH: usize = 64;

/// The maximum JSON node count `call_mcp_tool` accepts for target MCP arguments.
pub const MAX_MCP_GATEWAY_NODES: usize = 10_000;

/// Returns the gateway tool that invokes an on-demand MCP tool without adding
/// its schema to the top-level `tools` array.
#[must_use]
pub fn call_mcp_tool_spec() -> ToolSpec {
    ToolSpec {
        name: CALL_MCP_TOOL.to_owned(),
        description: "Call an on-demand MCP tool whose schema you loaded with `load_tools`. \
                      Pass the exact tool name and either `arguments` (JSON object) or \
                      `arguments_json` (JSON string)."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "tool": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_LOAD_CHARS,
                    "description": "Exact MCP tool name from the catalog or `load_tools` (e.g. 'linear/list_issues' or 'mcp__linear__list_issues')."
                },
                "arguments": {
                    "type": "object",
                    "description": "JSON object of arguments for the target MCP tool. Do not pass together with `arguments_json`."
                },
                "arguments_json": {
                    "type": "string",
                    "maxLength": MAX_MCP_GATEWAY_ARGS_BYTES,
                    "description": "JSON-encoded object string of arguments for the target MCP tool. Do not pass together with `arguments`."
                }
            },
            "required": ["tool"],
            "additionalProperties": false
        }),
    }
}

/// Returns the on-demand tool loader, which a run offers when its discovered
/// MCP catalog is larger than its direct-exposure limit or it may load one
/// of the built-in `neha`, `automation`, or `document` groups.
#[must_use]
pub fn load_tools_spec() -> ToolSpec {
    ToolSpec {
        name: LOAD_TOOLS.to_owned(),
        description: "Load on-demand MCP and built-in (`neha`, `automation`, `document`, \
                      `skill`, `template`) tool schemas before calling them. Pass exact names \
                      in `tools`, a `group` to list one server/group, or `query` (with \
                      optional `offset`) to search."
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
                    "description": "Exact tool names from the catalog (e.g. 'linear/list_issues', a model-facing MCP name, or a tool in the `neha`/`automation`/`document`/`skill`/`template` groups) to add to your tool list. Batch all tools you expect to need in one call."
                },
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_LOAD_CHARS,
                    "description": "Optional keyword search across group and server names, tool names, and descriptions."
                },
                "group": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_LOAD_CHARS,
                    "description": "Optional exact MCP server name (e.g. 'linear', 'computer:dev') or built-in group name (e.g. 'neha', 'automation') to list or scope `query` to."
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_LOAD_OFFSET,
                    "description": "Optional zero-based offset into search/group matches. Pass `next_offset` from a previous response to read the next page."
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

/// What one `load_tools` call asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadToolsCall {
    /// The exact catalog, model-facing, or built-in names to load, in request order.
    pub tools: Vec<String>,
    /// A keyword search over group and server names, tool names, and descriptions.
    pub query: Option<String>,
    /// An exact MCP server name or built-in group name to list or scope `query` to.
    pub group: Option<String>,
    /// Zero-based pagination offset for `query`/`group` matches.
    pub offset: Option<usize>,
}

/// What one `call_mcp_tool` gateway call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallMcpToolCall {
    /// The target MCP tool name (catalog name such as `server/tool` or
    /// model-facing name such as `mcp__server__tool`).
    pub tool: String,
    /// The validated JSON object arguments forwarded to the target MCP tool.
    pub arguments: serde_json::Value,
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
    ControlRequest {
        /// What the User should do, in one sentence.
        reason: String,
    },
    /// Searches the public web through the Space's active search provider.
    WebSearch {
        /// What to search for.
        query: String,
    },
    /// Reads one public web page as clean Markdown.
    WebFetch {
        /// The validated http(s) URL to read.
        url: String,
        /// The character offset to continue reading from, when named.
        offset: Option<usize>,
        /// How many characters to return, when named.
        max_chars: Option<usize>,
    },
    /// Calls a tool an MCP server gives the Bot, under its approvals.
    Mcp {
        /// The name the Model sees; the Space resolves the server and the
        /// tool's original name before it calls anything.
        name: String,
        /// The arguments the server receives.
        arguments: serde_json::Value,
    },
    /// Calls an on-demand MCP tool through the `call_mcp_tool` gateway, under
    /// the target tool's real server identity and approvals.
    InvokeMcp(CallMcpToolCall),
    /// Operates on an Automation in the record.
    Automation(AutomationCall),
    /// Schedules or cancels a per-Conversation/Thread one-shot deferred self-wake.
    ScheduleWake(ScheduleWakeCall),
    /// Manages the acting User's Bots and Groups.
    SpaceManagement(SpaceManagementCall),
    /// Presents a navigation-only action bar in the conversation.
    PresentAction(ActionCardInput),
    /// Presents a declarative presentational Card in the conversation.
    PresentCard(ViewCardInput),
    /// Presents a Task Status Card in the conversation.
    PresentTaskStatus(PresentTaskStatusCall),
    /// Presents an inline interactive HTML widget Card in the conversation.
    PresentWidget(PresentWidgetCall),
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
    /// Saves or updates one reusable Skill for this Bot or the Space.
    SkillSave(SkillSaveCall),
    /// Creates a private Board or private Group for work with this Bot.
    SelfContainer(SelfContainerCall),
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

/// Parses the arguments of a `request_control` call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlRequestArguments {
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

/// Parses and validates the arguments of an `ask_user` call.
///
/// Every refusal is a fixed message that names only the field or bound, never
/// a raw argument value, so a malformed call cannot leak text into the record.
fn parse_question_input(arguments: &str) -> Result<QuestionInput, String> {
    let value: serde_json::Value = serde_json::from_str(arguments)
        .map_err(|_| "ask_user arguments must be valid JSON".to_owned())?;
    let object = value
        .as_object()
        .ok_or_else(|| "ask_user arguments must be a JSON object".to_owned())?;
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "text" | "options" | "multi" | "fields" | "detail"
        )
    }) {
        return Err("ask_user takes only text, options, multi, fields, and detail".to_owned());
    }
    let Some(text) = object.get("text").and_then(serde_json::Value::as_str) else {
        return Err("ask_user needs text".to_owned());
    };
    let options = match object.get("options") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Array(items)) => {
            if !(2..=6).contains(&items.len()) {
                return Err("ask_user options are 2 to 6 choices of 1 to 80 characters".to_owned());
            }
            let mut options = Vec::with_capacity(items.len());
            for item in items {
                let Some(option) = item.as_str() else {
                    return Err(
                        "ask_user options are 2 to 6 choices of 1 to 80 characters".to_owned()
                    );
                };
                options.push(option.to_owned());
            }
            Some(options)
        }
        Some(_) => {
            return Err("ask_user options are 2 to 6 choices of 1 to 80 characters".to_owned());
        }
    };
    let multi = match object.get("multi") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Bool(multi)) => Some(*multi),
        Some(_) => return Err("ask_user multi is true or false".to_owned()),
    };
    let fields = match object.get("fields") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Array(items)) => {
            if !(2..=4).contains(&items.len()) {
                return Err("ask_user fields are 2 to 4 fields".to_owned());
            }
            let mut fields = Vec::with_capacity(items.len());
            for item in items {
                let field = QuestionField::try_from(item.clone())
                    .map_err(|error| question_error(&error))?;
                fields.push(field);
            }
            Some(fields)
        }
        Some(_) => return Err("ask_user fields are 2 to 4 fields".to_owned()),
    };
    let detail = match object.get("detail") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(detail)) => Some(detail.clone()),
        Some(_) => return Err("ask_user detail is text".to_owned()),
    };
    let input = QuestionInput {
        text: text.to_owned(),
        options,
        multi,
        fields,
        detail,
    };
    input.validate().map_err(|error| question_error(&error))?;
    Ok(input)
}

/// Returns the fixed message of a Question validation error.
fn question_error(error: &neha::record::EventDataError) -> String {
    match error {
        neha::record::EventDataError::Data(message) => message.clone(),
        other => other.to_string(),
    }
}

/// The largest script call: a skill name, a script name, and 64 arguments of
/// 4 KiB each fit well under this.
const MAX_SCRIPT_CALL_BYTES: usize = 300 * 1024;

/// Whether a JSON value carries an explicit `null` anywhere.
fn contains_json_null(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => true,
        serde_json::Value::Array(items) => items.iter().any(contains_json_null),
        serde_json::Value::Object(map) => map.values().any(contains_json_null),
        _ => false,
    }
}

/// Turns one raw tool call into what it asks for.
pub fn parse(name: &str, arguments: &str) -> Result<Call, String> {
    // The optional target Computer is read by the Space before it parses the
    // call as the action the Computer receives.
    let stripped = offers_computer_parameter(name).then(|| without_computer(arguments));
    let arguments = stripped.as_deref().unwrap_or(arguments);
    match name {
        WEB_SEARCH | WEB_FETCH => web::parse(name, arguments).map(Call::Space),
        LIST_COMPUTERS => Ok(Call::Space(SpaceCall::ListComputers)),
        PRESENT_ACTION => present_action::parse(arguments)
            .map(|input| Call::Space(SpaceCall::PresentAction(input))),
        PRESENT_CARD => {
            present_card::parse(arguments).map(|input| Call::Space(SpaceCall::PresentCard(input)))
        }
        PRESENT_TASK_STATUS => present_task_status::parse(arguments)
            .map(|call| Call::Space(SpaceCall::PresentTaskStatus(call))),
        PRESENT_WIDGET => {
            present_widget::parse(arguments).map(|call| Call::Space(SpaceCall::PresentWidget(call)))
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
        SKILL_SAVE => {
            parse_skill_save(arguments).map(|call| Call::Space(SpaceCall::SkillSave(call)))
        }
        CREATE_BOARD | CREATE_GROUP | LIST_MY_GROUPS | CREATE_TASK => {
            parse_self_container(name, arguments)
                .map(|call| Call::Space(SpaceCall::SelfContainer(call)))
        }
        TRANSFER_FILE => {
            let arguments: TransferFileArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            if arguments.from_path.trim().is_empty() || arguments.to_path.trim().is_empty() {
                return Err("transfer_file names a source and a destination path".to_owned());
            }
            Ok(Call::Space(SpaceCall::TransferFile(TransferFileCall {
                from_computer: non_empty_trimmed(arguments.from_computer),
                from_path: arguments.from_path,
                to_computer: non_empty_trimmed(arguments.to_computer),
                to_path: arguments.to_path,
            })))
        }
        _ if is_space_management(name) => space_management::parse(name, arguments)
            .map(|call| Call::Space(SpaceCall::SpaceManagement(call))),
        SKILL => {
            let arguments: SkillArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::Skill {
                name: arguments.name.trim().to_owned(),
                reference: non_empty_trimmed(arguments.reference),
            }))
        }
        _ if is_load_tools(name) => Ok(Call::Space(SpaceCall::LoadTools(load_tools_arguments(
            arguments,
        )?))),
        _ if is_call_mcp_tool(name) => Ok(Call::Space(SpaceCall::InvokeMcp(
            call_mcp_tool_arguments(arguments)?,
        ))),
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
        REQUEST_CONTROL => {
            let arguments: ControlRequestArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let reason = arguments.reason.trim().to_owned();
            if reason.is_empty() {
                return Err("the control request says what the User should do".to_owned());
            }
            if reason.len() > neha::record::MAX_CONTROL_REQUEST_TEXT_BYTES {
                return Err(format!(
                    "the control request is larger than {} bytes",
                    neha::record::MAX_CONTROL_REQUEST_TEXT_BYTES
                ));
            }
            Ok(Call::Space(SpaceCall::ControlRequest { reason }))
        }
        ASK_USER => parse_question_input(arguments).map(Call::Question),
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
            let title = normalize_task_title(arguments.title)?;
            if let Some(state) = arguments.state {
                check_draft_or_ready(state)?;
            }
            if arguments.start_run && arguments.state != Some(neha::record::TaskState::Draft) {
                return Err("start_run is only valid when state is \"draft\"".to_owned());
            }
            if arguments.start_run && arguments.assignee.is_none() {
                return Err("start_run requires an assignee".to_owned());
            }
            Ok(Call::Space(SpaceCall::Task(TaskCall::Create {
                title,
                text: arguments.text,
                state: arguments.state,
                start_run: arguments.start_run,
                tags: arguments.tags,
                needs: arguments.needs,
                assignee: arguments.assignee,
            })))
        }
        TASK_ATTACH => {
            let arguments: TaskAttachArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let title = normalize_task_title(arguments.title)?;
            if let Some(state) = arguments.state {
                check_attach_state(state)?;
            }
            Ok(Call::Space(SpaceCall::Task(TaskCall::Attach {
                group: arguments.group,
                thread: arguments.thread,
                title,
                state: arguments.state,
                tags: arguments.tags,
                needs: arguments.needs,
                assignee: arguments.assignee,
            })))
        }
        TASK_SET_STATE => {
            let arguments: TaskSetStateArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let state = arguments.state.map(check_settable_state).transpose()?;
            if state == Some(neha::record::TaskState::Blocked) && arguments.reason.is_none() {
                return Err("task_set_state with state=\"blocked\" needs a reason".to_owned());
            }
            if arguments.reason.is_some() && state != Some(neha::record::TaskState::Blocked) {
                return Err("task_set_state reason is only valid with state=\"blocked\"".to_owned());
            }
            let title = normalize_task_title(arguments.title)?;
            let reason = normalize_task_reason(arguments.reason)?;
            if state.is_none() && title.is_none() && arguments.assignee.is_none() {
                return Err("task_set_state needs state, title, or assignee".to_owned());
            }
            Ok(Call::Space(SpaceCall::Task(TaskCall::SetState {
                group: arguments.group,
                task: arguments.task,
                state,
                title,
                assignee: arguments.assignee,
                reason,
            })))
        }
        TASK_COMPLETE => {
            let arguments: TaskCompleteArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let summary = normalize_task_reason(arguments.summary)?;
            Ok(Call::Space(SpaceCall::Task(TaskCall::Complete {
                task: arguments.task,
                summary,
            })))
        }
        TASK_PLAN => {
            let mut arguments: TaskPlanArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let plan_title = match arguments.plan_title.take() {
                None => None,
                Some(raw) => {
                    let trimmed = raw.trim().to_owned();
                    neha::record::check_strict_text(
                        &trimmed,
                        neha::record::MAX_TASK_LIST_TITLE_CHARS,
                        "plan_title",
                    )
                    .map_err(|error| error.to_string())?;
                    Some(trimmed)
                }
            };
            for item in &mut arguments.tasks {
                item.title = normalize_task_title(item.title.take())?;
                if let Some(state) = item.state {
                    check_draft_or_ready(state)?;
                }
            }
            Ok(Call::Space(SpaceCall::Task(TaskCall::Plan {
                call: String::new(),
                title: plan_title,
                tasks: arguments.tasks,
            })))
        }
        TASK_LIST => {
            let value: serde_json::Value =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            if contains_json_null(&value) {
                return Err("task_list arguments cannot be null".to_owned());
            }
            let arguments: TaskListArguments =
                serde_json::from_value(value).map_err(|error| error.to_string())?;
            let activity = match arguments.activity {
                Some(activity)
                    if matches!(activity.as_str(), "waiting" | "running" | "failed" | "idle") =>
                {
                    Some(activity)
                }
                Some(activity) => {
                    return Err(format!(
                        "task_list activity must be \"waiting\", \"running\", \"failed\", or \"idle\", got \"{activity}\""
                    ));
                }
                None => None,
            };
            let states = match arguments.states {
                None => Vec::new(),
                Some(states) => {
                    if states.is_empty() || states.len() > MAX_TASK_LIST_STATES {
                        return Err(format!(
                            "task_list states must name 1 to {MAX_TASK_LIST_STATES} lifecycle states"
                        ));
                    }
                    let mut unique = Vec::with_capacity(states.len());
                    for state in states {
                        if unique.contains(&state) {
                            return Err(
                                "task_list states must not repeat a lifecycle state".to_owned()
                            );
                        }
                        unique.push(state);
                    }
                    unique
                }
            };
            if let Some(hours) = arguments.completed_since_hours
                && !(1..=MAX_TASK_LIST_COMPLETED_SINCE_HOURS).contains(&hours)
            {
                return Err(format!(
                    "task_list completed_since_hours must be 1 to {MAX_TASK_LIST_COMPLETED_SINCE_HOURS}"
                ));
            }
            let limit = arguments.limit.unwrap_or(DEFAULT_TASK_LIST_LIMIT);
            if !(1..=MAX_TASK_LIST_LIMIT).contains(&limit) {
                return Err(format!(
                    "task_list limit must be 1 to {MAX_TASK_LIST_LIMIT}"
                ));
            }
            Ok(Call::Space(SpaceCall::Task(TaskCall::List {
                group: arguments.group,
                activity,
                mine_only: arguments.mine_only,
                states,
                completed_since_hours: arguments.completed_since_hours,
                limit,
            })))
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
            let reason = normalize_task_reason(arguments.reason)?;
            Ok(Call::Space(SpaceCall::Task(TaskCall::Fail {
                task: arguments.task,
                reason,
            })))
        }
        SCHEDULE_WAKE => Ok(Call::Space(SpaceCall::ScheduleWake(wake::parse(
            arguments,
        )?))),
        AUTOMATION_CREATE => {
            let arguments: AutomationCreateArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::Automation(AutomationCall::Create {
                name: arguments.name,
                when: arguments.when,
                prompt: arguments.prompt,
            })))
        }
        AUTOMATION_LIST => {
            serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::Automation(AutomationCall::List)))
        }
        AUTOMATION_UPDATE => {
            let arguments = serde_json::from_str::<neha::record::AutomationUpdate>(arguments)
                .map_err(|error| error.to_string())?;
            arguments.validate().map_err(|error| error.to_string())?;
            Ok(Call::Space(SpaceCall::Automation(AutomationCall::Update(
                arguments,
            ))))
        }
        AUTOMATION_PAUSE | AUTOMATION_DELETE | AUTOMATION_RUN => {
            let arguments: AutomationArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            let call = match name {
                AUTOMATION_PAUSE => AutomationCall::Pause {
                    work: arguments.work,
                },
                AUTOMATION_DELETE => AutomationCall::Remove {
                    work: arguments.work,
                },
                _ => AutomationCall::Run {
                    work: arguments.work,
                },
            };
            Ok(Call::Space(SpaceCall::Automation(call)))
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
        PING_USER => Ok(Call::Memory(ping_user(arguments)?)),
        CANVAS_READ => Ok(Call::Memory(canvas_read(arguments)?)),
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
        .find(|key| !matches!(key.as_str(), "tools" | "query" | "group" | "offset"))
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
    let group = match object.get("group") {
        None => None,
        Some(serde_json::Value::String(group)) => {
            if group.is_empty() {
                return Err("a load_tools group is empty".to_owned());
            }
            if group.chars().count() > MAX_LOAD_CHARS {
                return Err(format!(
                    "a tool group is at most {MAX_LOAD_CHARS} characters"
                ));
            }
            let group = group.trim();
            (!group.is_empty()).then(|| group.to_owned())
        }
        Some(_) => return Err("load_tools `group` must be a string".to_owned()),
    };
    let offset = match object.get("offset") {
        None => None,
        Some(serde_json::Value::Number(number)) => {
            let Some(value) = number.as_u64() else {
                return Err("load_tools `offset` must be a non-negative integer".to_owned());
            };
            let Ok(value) = usize::try_from(value) else {
                return Err(format!("load_tools `offset` is at most {MAX_LOAD_OFFSET}"));
            };
            if value > MAX_LOAD_OFFSET {
                return Err(format!("load_tools `offset` is at most {MAX_LOAD_OFFSET}"));
            }
            Some(value)
        }
        Some(_) => return Err("load_tools `offset` must be a non-negative integer".to_owned()),
    };
    if tools.is_empty() && query.is_none() && group.is_none() {
        return Err("load_tools needs at least one tool name, a query, or a group".to_owned());
    }

    Ok(LoadToolsCall {
        tools,
        query,
        group,
        offset,
    })
}

/// Unwraps and validates a `call_mcp_tool` wrapper object into the target MCP
/// tool name and JSON object arguments.
pub fn unwrap_call_mcp_tool(value: &serde_json::Value) -> Result<CallMcpToolCall, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "call_mcp_tool takes a JSON object".to_owned())?;
    if let Some(unknown) = object
        .keys()
        .find(|key| !matches!(key.as_str(), "tool" | "arguments" | "arguments_json"))
    {
        return Err(format!("call_mcp_tool does not take {unknown:?}"));
    }
    let raw_tool = object
        .get("tool")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "call_mcp_tool requires a non-empty `tool` string".to_owned())?;
    if raw_tool.chars().count() > MAX_LOAD_CHARS {
        return Err(format!(
            "call_mcp_tool `tool` is at most {MAX_LOAD_CHARS} characters"
        ));
    }
    let tool = raw_tool.trim();
    if tool.is_empty() {
        return Err("call_mcp_tool requires a non-empty `tool` string".to_owned());
    }
    let has_arguments = object
        .get("arguments")
        .is_some_and(|value| !value.is_null());
    let has_arguments_json = object
        .get("arguments_json")
        .is_some_and(|value| !value.is_null());
    if has_arguments && has_arguments_json {
        return Err(
            "call_mcp_tool accepts either `arguments` or `arguments_json`, not both".to_owned(),
        );
    }
    let arguments = if has_arguments {
        let args = object
            .get("arguments")
            .expect("checked has_arguments above");
        if !args.is_object() {
            return Err("call_mcp_tool `arguments` must be a JSON object".to_owned());
        }
        let serialized_len = serde_json::to_string(args)
            .map(|text| text.len())
            .unwrap_or(usize::MAX);
        if serialized_len > MAX_MCP_GATEWAY_ARGS_BYTES {
            return Err(format!(
                "call_mcp_tool `arguments` exceeds {MAX_MCP_GATEWAY_ARGS_BYTES} bytes"
            ));
        }
        validate_mcp_gateway_json(args)?;
        args.clone()
    } else if has_arguments_json {
        let raw_json = object
            .get("arguments_json")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "call_mcp_tool `arguments_json` must be a JSON string".to_owned())?;
        if raw_json.len() > MAX_MCP_GATEWAY_ARGS_BYTES {
            return Err(format!(
                "call_mcp_tool `arguments_json` exceeds {MAX_MCP_GATEWAY_ARGS_BYTES} bytes"
            ));
        }
        let parsed: serde_json::Value = serde_json::from_str(raw_json).map_err(|error| {
            format!("call_mcp_tool `arguments_json` is not valid JSON: {error}")
        })?;
        if !parsed.is_object() {
            return Err("call_mcp_tool `arguments_json` must decode to a JSON object".to_owned());
        }
        validate_mcp_gateway_json(&parsed)?;
        parsed
    } else {
        serde_json::Value::Object(serde_json::Map::new())
    };
    Ok(CallMcpToolCall {
        tool: tool.to_owned(),
        arguments,
    })
}

/// Parses raw JSON arguments for `call_mcp_tool`.
fn call_mcp_tool_arguments(arguments: &str) -> Result<CallMcpToolCall, String> {
    if arguments.len() > MAX_MCP_GATEWAY_ARGS_BYTES + 4096 {
        return Err(format!(
            "call_mcp_tool arguments exceed {MAX_MCP_GATEWAY_ARGS_BYTES} bytes"
        ));
    }
    let value: serde_json::Value =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    unwrap_call_mcp_tool(&value)
}

/// Validates JSON nesting depth, total node count, and rejects prototype-
/// pollution keys anywhere in the target MCP arguments tree.
fn validate_mcp_gateway_json(root: &serde_json::Value) -> Result<(), String> {
    let mut stack: Vec<(&serde_json::Value, usize)> = vec![(root, 0)];
    let mut nodes: usize = 0;
    while let Some((value, depth)) = stack.pop() {
        if depth > MAX_MCP_GATEWAY_DEPTH {
            return Err(format!(
                "call_mcp_tool arguments exceed maximum nesting depth of {MAX_MCP_GATEWAY_DEPTH}"
            ));
        }
        nodes += 1;
        if nodes > MAX_MCP_GATEWAY_NODES {
            return Err(format!(
                "call_mcp_tool arguments exceed maximum size of {MAX_MCP_GATEWAY_NODES} JSON nodes"
            ));
        }
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    if matches!(key.as_str(), "__proto__" | "constructor" | "prototype") {
                        return Err(format!(
                            "call_mcp_tool arguments must not contain forbidden key {key:?}"
                        ));
                    }
                    stack.push((child, depth + 1));
                }
            }
            serde_json::Value::Array(items) => {
                for child in items {
                    stack.push((child, depth + 1));
                }
            }
            _ => {}
        }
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
            let arguments: ReadArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            check_path(&arguments.path)?;
            let offset = match arguments.offset {
                None => None,
                Some(value) if value < 1 => {
                    return Err("offset must be at least 1".to_owned());
                }
                Some(value) => {
                    Some(u32::try_from(value).map_err(|_| "offset is out of range".to_owned())?)
                }
            };
            let limit = match arguments.limit {
                None => None,
                Some(value) if value < 1 => {
                    return Err("limit must be at least 1".to_owned());
                }
                Some(value) if value > i64::from(MAX_READ_LIMIT) => {
                    return Err(format!("limit must be at most {MAX_READ_LIMIT}"));
                }
                Some(value) => Some(value as u32),
            };
            Ok(Action::ReadFile {
                path: arguments.path,
                offset,
                limit,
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
        EDIT_FILE => {
            let arguments: EditArguments =
                serde_json::from_str(arguments).map_err(|error| error.to_string())?;
            check_path(&arguments.path)?;
            if arguments.old_string.is_empty() {
                return Err("old_string must not be empty".to_owned());
            }
            if arguments.old_string == arguments.new_string {
                return Err("old_string and new_string must differ".to_owned());
            }
            if arguments.old_string.len() > MAX_WRITE_BYTES {
                return Err(format!("old_string is larger than {MAX_WRITE_BYTES} bytes"));
            }
            if arguments.new_string.len() > MAX_WRITE_BYTES {
                return Err(format!("new_string is larger than {MAX_WRITE_BYTES} bytes"));
            }
            Ok(Action::EditFile {
                path: arguments.path,
                old_string: arguments.old_string,
                new_string: arguments.new_string,
                replace_all: arguments.replace_all,
            })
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
        DOCUMENT_RENDER | DOCUMENT_CONVERT | DOCUMENT_RECALCULATE => {
            document::action(name, arguments)
        }
        SCREEN_ACT => Err("screen_act is a Space call, not a Computer action".to_owned()),
        BROWSER_ACT => Err("browser_act is a Space call, not a Computer action".to_owned()),
        BROWSER_NAVIGATE => browser::navigate_action(arguments),
        BROWSER_SNAPSHOT => browser::snapshot_action(arguments),
        _ => Err(format!("there is no tool named {name}")),
    }
}

/// Normalizes an optional identifier field so an empty or blank string acts as
/// omitted rather than a lookup for `""`.
fn non_empty_trimmed(value: Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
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

pub(super) fn check_path(path: &str) -> Result<(), String> {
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
struct ReadArguments {
    path: String,
    #[serde(default)]
    offset: Option<i64>,
    #[serde(default)]
    limit: Option<i64>,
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
struct EditArguments {
    path: String,
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArguments {}

#[cfg(test)]
mod tests;
