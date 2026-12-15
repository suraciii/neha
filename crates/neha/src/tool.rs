//! The built-in tool vocabulary shared by the loop and the Space.
//!
//! These names, predicates, and the plan-argument parser are pure data and
//! rules: the loop declares the tool schemas and parses every call, while the
//! Space's record projection and approval cards name the same tools. Keeping
//! them here gives both crates one authoritative definition without a
//! dependency from the domain crate on the loop.

use serde::Deserialize;

use crate::record::{MAX_PLAN_ENTRIES, PlanEntry, PlanState};

/// The shell tool.
pub const SHELL: &str = "shell";
/// The tool that starts a managed process or terminal session.
pub const PROCESS_START: &str = "process_start";
/// The tool that reads a managed session's output by cursor.
pub const PROCESS_READ: &str = "process_read";
/// The tool that writes input, or one signal, into a managed session.
pub const PROCESS_WRITE: &str = "process_write";
/// The tool that stops a managed session.
pub const PROCESS_STOP: &str = "process_stop";
/// The tool that lists a Run's managed sessions.
pub const PROCESS_LIST: &str = "process_list";
/// The read file tool.
pub const READ_FILE: &str = "read_file";
/// The write file tool.
pub const WRITE_FILE: &str = "write_file";
/// The list files tool.
pub const LIST_FILES: &str = "list_files";
/// The tool that loads a skill's body.
pub const SKILL: &str = "skill";
/// The action that runs a skill's script on the Computer.
pub const RUN_SKILL_SCRIPT: &str = "run_skill_script";
/// The tool that loads the schemas of MCP and built-in `neha` tools on demand.
pub const LOAD_TOOLS: &str = "load_tools";
/// The former name of [`LOAD_TOOLS`], kept so a recorded call still resumes.
pub const LEGACY_LOAD_MCP_TOOLS: &str = "load_mcp_tools";
/// The tool that spawns a background Subagent.
pub const SUBAGENT_SPAWN: &str = "subagent_spawn";
/// The tool that lists the Conversation's Subagents.
pub const SUBAGENT_LIST: &str = "subagent_list";
/// The tool that stops one Subagent.
pub const SUBAGENT_STOP: &str = "subagent_stop";
/// The tool that continues one Subagent with a follow-up request.
pub const SUBAGENT_SEND: &str = "subagent_send";
/// Every Subagent tool.
pub const SUBAGENT_NAMES: &[&str] = &[SUBAGENT_SPAWN, SUBAGENT_LIST, SUBAGENT_STOP, SUBAGENT_SEND];
/// The Board tool that lists Tasks.
pub const TASK_LIST: &str = "task_list";
/// The memory tool that writes an entry.
pub const REMEMBER: &str = "remember";
/// The memory tool that removes entries.
pub const FORGET: &str = "forget";
/// The memory tool that reads the entries that apply.
pub const LIST_MEMORIES: &str = "list_memories";
/// The memory tool that searches earlier Messages.
pub const SEARCH_HISTORY: &str = "search_history";
/// The memory tool that reads earlier Messages and pruned tool results.
pub const READ_HISTORY: &str = "read_history";
/// The Record tool that lists a Group's recent Threads or reads one Thread.
pub const GROUP_READ: &str = "group_read";
/// The Record tool that searches a Group's history.
pub const GROUP_SEARCH: &str = "group_search";
/// The Record tool that reads a Group's shared Markdown Canvas.
pub const CANVAS_READ: &str = "canvas_read";
/// The plan tool that replaces the run's plan.
pub const PLAN: &str = "plan";
/// The Vault tool that asks the acting User for a credential.
pub const REQUEST_CREDENTIAL: &str = "request_credential";
/// The Vault tool that lists the entries the Bot may use.
pub const LIST_CREDENTIALS: &str = "list_credentials";
/// The Vault tool that removes one entry the Bot may use.
pub const DELETE_CREDENTIAL: &str = "delete_credential";
/// The tool that reads the Bot's screen as a picture.
pub const SCREENSHOT: &str = "screenshot";
/// The tool that runs an ordered batch of screen actions.
pub const SCREEN_ACT: &str = "screen_act";
/// The tool that asks the User to take control of the Bot's screen.
pub const REQUEST_TAKEOVER: &str = "request_takeover";
/// The built-in tool that blindly types a Vault secret into a Local app control.
pub const APP_TYPE_SECRET: &str = "app_type_secret";
/// The Local Computer's window and accessibility-ref tools, in offer order.
pub const APP_NAMES: [&str; 7] = [
    "app_windows",
    "app_snapshot",
    "app_click",
    "app_type",
    APP_TYPE_SECRET,
    "app_set_value",
    "app_scroll",
];
/// The screen tools, in the order they are offered.
pub const SCREEN_NAMES: [&str; 2] = [SCREENSHOT, SCREEN_ACT];
/// The Space management tool that reads one Board context.
pub const SPACE_READ_CONTEXT: &str = "space_read_context";
/// The Space management tool that adds a member to a Group.
pub const SPACE_ADD_GROUP_MEMBER: &str = "space_add_group_member";
/// The tool that asks the acting User a Question.
pub const ASK_USER: &str = "ask_user";

/// Returns whether a tool manages the Conversation's Subagents.
#[must_use]
pub fn is_subagent(name: &str) -> bool {
    SUBAGENT_NAMES.contains(&name)
}

/// Whether a successful call is the look a handoff resume owes.
///
/// Only the built-in `screenshot` and the Local app snapshot end the
/// obligation. A `screen_act` trailing picture is a fresh look for the record
/// and the next decision, not the deliberate observation the resumed run owes.
#[must_use]
pub fn clears_observation(name: &str) -> bool {
    name == SCREENSHOT || name == "app_snapshot"
}

/// A screenshot the `screenshot` tool took, or a `screen_act` returned, needs
/// recorded pixels. A Local app snapshot carries its observation as text.
#[must_use]
pub fn observes_screen(name: &str, has_picture: bool) -> bool {
    (matches!(name, SCREENSHOT | SCREEN_ACT) && has_picture) || name == "app_snapshot"
}

/// Returns whether a tool works a Computer's screen.
#[must_use]
pub fn is_screen(name: &str) -> bool {
    SCREEN_NAMES.contains(&name) || APP_NAMES.contains(&name)
}

/// Parses the arguments of a `plan` call into the whole list it writes.
///
/// An empty list clears the plan. Each title is judged as written before it
/// is trimmed, so the record and the tool apply the same bounds: an
/// over-limit call fails and changes nothing.
///
/// # Errors
///
/// Returns the error text the Model reads when the arguments are not a plan
/// list, hold too many entries, or name an invalid entry.
pub fn parse_plan_arguments(arguments: &str) -> Result<Vec<PlanEntry>, String> {
    let arguments: PlanArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    if arguments.entries.len() > MAX_PLAN_ENTRIES {
        return Err(format!("a plan holds at most {MAX_PLAN_ENTRIES} entries"));
    }
    let mut entries = Vec::with_capacity(arguments.entries.len());
    for entry in arguments.entries {
        // The record and the tool judge the same text: the title as the Bot
        // wrote it, before the tool trims it, and an over-limit write changes
        // nothing.
        let written = PlanEntry {
            title: entry.title,
            state: entry.state,
        };
        written.validate().map_err(|error| error.to_string())?;
        let title = written.title.trim().to_owned();
        if title.is_empty() {
            return Err("a plan entry needs a title".to_owned());
        }
        entries.push(PlanEntry {
            title,
            state: written.state,
        });
    }

    Ok(entries)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanArguments {
    entries: Vec<PlanArgumentsEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanArgumentsEntry {
    title: String,
    state: PlanState,
}
