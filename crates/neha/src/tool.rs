//! The built-in tool vocabulary shared by the loop and the Space.
//!
//! These names, predicates, and the plan-argument parser are pure data and
//! rules: the loop declares the tool schemas and parses every call, while the
//! Space's record projection and approval cards name the same tools. Keeping
//! them here gives both crates one authoritative definition without a
//! dependency from the domain crate on the loop.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::Value;

use crate::id::Id;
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
/// The edit file tool.
pub const EDIT_FILE: &str = "edit_file";
/// The list files tool.
pub const LIST_FILES: &str = "list_files";
/// The tool that loads a skill's body.
pub const SKILL: &str = "skill";
/// The on-demand tool that saves or updates a reusable Skill for this Bot.
pub const SKILL_SAVE: &str = "skill_save";
/// The action that runs a skill's script on the Computer.
pub const RUN_SKILL_SCRIPT: &str = "run_skill_script";
/// The tool that loads the schemas of MCP and built-in `neha` tools on demand.
pub const LOAD_TOOLS: &str = "load_tools";
/// The gateway tool that invokes an on-demand MCP tool without mutating the
/// top-level `tools` array.
pub const CALL_MCP_TOOL: &str = "call_mcp_tool";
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
/// The memory tool that finds the Bot's Files and Pages by name or title.
pub const LIBRARY_SEARCH: &str = "library_search";
/// The Record tool that lists a Group's recent Threads or reads one Thread.
pub const GROUP_READ: &str = "group_read";
/// The Record tool that searches a Group's history.
pub const GROUP_SEARCH: &str = "group_search";
/// The Record tool that reads a Group's shared Markdown Canvas.
pub const CANVAS_READ: &str = "canvas_read";
/// The plan tool that replaces the run's plan.
pub const PLAN: &str = "plan";
/// The Record tool that schedules or cancels a one-shot deferred self-wake for
/// the current Chat, Thread, or Board Task.
pub const SCHEDULE_WAKE: &str = "schedule_wake";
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
pub const REQUEST_CONTROL: &str = "request_control";
/// The built-in tool that searches the public web.
pub const WEB_SEARCH: &str = "web_search";
/// The built-in tool that reads one public web page as clean Markdown.
pub const WEB_FETCH: &str = "web_fetch";
/// The built-in web tools, in the order they are offered.
pub const WEB_NAMES: [&str; 2] = [WEB_SEARCH, WEB_FETCH];
/// The tool that opens an http(s) URL in the Bot's Hosted browser.
pub const BROWSER_NAVIGATE: &str = "browser_navigate";
/// The tool that reads a bounded semantic snapshot of the Hosted browser page.
pub const BROWSER_SNAPSHOT: &str = "browser_snapshot";
/// The tool that runs browser actions against the latest browser snapshot.
pub const BROWSER_ACT: &str = "browser_act";
/// The built-in tool that blindly types a Vault secret into a Local app control.
pub const APP_TYPE_SECRET: &str = "app_type_secret";
/// Lists the Local Computer's targetable applications and windows.
pub const APP_WINDOWS: &str = "app_windows";
/// Reads an application or window accessibility tree as qualified element refs.
pub const APP_OBSERVE: &str = "app_observe";
/// Runs an ordered batch of accessibility and input actions on a Local app.
pub const APP_ACT: &str = "app_act";
/// The Local Computer's application-control tools, in offer order.
pub const APP_NAMES: [&str; 3] = [APP_WINDOWS, APP_OBSERVE, APP_ACT];
/// The retired Local application tools, kept so historical records and
/// replayed calls still name the screen family.
pub const LEGACY_APP_NAMES: [&str; 6] = [
    "app_snapshot",
    "app_click",
    "app_type",
    APP_TYPE_SECRET,
    "app_set_value",
    "app_scroll",
];
/// The screen tools, in the order they are offered.
pub const SCREEN_NAMES: [&str; 2] = [SCREENSHOT, SCREEN_ACT];
/// The Hosted browser semantic tools, in the order they are offered.
pub const BROWSER_NAMES: [&str; 3] = [BROWSER_NAVIGATE, BROWSER_SNAPSHOT, BROWSER_ACT];
/// The Space management tool that reads one Board context.
pub const SPACE_READ_CONTEXT: &str = "space_read_context";
/// The Space management tool that adds a member to a Group.
pub const SPACE_ADD_GROUP_MEMBER: &str = "space_add_group_member";
/// The built-in tool that presents a declarative view Card.
pub const PRESENT_CARD: &str = "present_card";
/// The built-in tool that presents a Task Status Card.
pub const PRESENT_TASK_STATUS: &str = "present_task_status";
/// The built-in tool that presents an inline interactive HTML widget Card.
pub const PRESENT_WIDGET: &str = "present_widget";
/// The tool that asks the acting User a Question.
pub const ASK_USER: &str = "ask_user";
/// The Record tool that attaches a soft summon to the final Message.
pub const PING_USER: &str = "ping_user";
/// The Record tool that reads a Bot's whitelisted template source.
pub const BOT_TEMPLATE_INSPECT: &str = "bot_template_inspect";
/// The Record tool that validates, scans, and stages a Bot template draft Card.
pub const BOT_TEMPLATE_STAGE: &str = "bot_template_stage";
/// The on-demand tool that renders document pages as images.
pub const DOCUMENT_RENDER: &str = "document_render";
/// The on-demand tool that converts a document to another format.
pub const DOCUMENT_CONVERT: &str = "document_convert";
/// The on-demand tool that recalculates a workbook's formulas.
pub const DOCUMENT_RECALCULATE: &str = "document_recalculate";
/// The document tools, in the order they are offered.
pub const DOCUMENT_NAMES: [&str; 3] = [DOCUMENT_RENDER, DOCUMENT_CONVERT, DOCUMENT_RECALCULATE];

/// The MCP arguments a summary reads first, in priority order.
pub const MCP_ARGUMENT_KEYS: &[&str] = &[
    "query", "q", "keyword", "search", "url", "path", "title", "name",
];
/// The longest fallback scalar an MCP summary shows, in characters.
pub const MCP_FALLBACK_MAX_CHARS: usize = 120;
/// Case-insensitive fragments that make an MCP argument key sensitive.
pub const SENSITIVE_ARGUMENT_KEY_PARTS: &[&str] = &[
    "secret",
    "password",
    "passwd",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "authorization",
    "auth",
    "credential",
    "cookie",
    "private",
    "bearer",
    "signature",
];
/// The MCP argument key that is sensitive on its own.
pub const SENSITIVE_ARGUMENT_KEY_EXACT: &str = "key";
/// Suffixes that make an MCP argument key sensitive.
pub const SENSITIVE_ARGUMENT_KEY_SUFFIXES: &[&str] = &["_key", "-key"];

/// Returns whether an MCP argument key may carry a secret or credential and
/// must therefore never feed a fallback summary value.
#[must_use]
pub fn sensitive_argument_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key == SENSITIVE_ARGUMENT_KEY_EXACT
        || SENSITIVE_ARGUMENT_KEY_SUFFIXES
            .iter()
            .any(|suffix| key.ends_with(suffix))
        || SENSITIVE_ARGUMENT_KEY_PARTS
            .iter()
            .any(|part| key.contains(part))
}

/// Returns the arguments that identify one tool call, ignoring display-only
/// text that Vault scrubbing may keep on one record and drop on another.
///
/// A built-in call (`server.is_none()`) may carry a top-level `summary`
/// written for the User. The recorded copy is sanitized per event, so a
/// transient scrub failure or a rotated Vault value can leave the field in one
/// copy and omit it from another; identity comparisons project both copies
/// through this rule so they still name the same call. An MCP server owns its
/// arguments, so `server.is_some()` returns the complete value unchanged.
#[must_use]
pub fn identity_arguments<'a>(server: Option<Id>, arguments: &'a Value) -> Cow<'a, Value> {
    if server.is_some() {
        return Cow::Borrowed(arguments);
    }
    let Value::Object(entries) = arguments else {
        return Cow::Borrowed(arguments);
    };
    if !entries.contains_key("summary") {
        return Cow::Borrowed(arguments);
    }
    let mut entries = entries.clone();
    entries.remove("summary");
    Cow::Owned(Value::Object(entries))
}

/// Returns [`identity_arguments`] for one named tool, also omitting
/// `process_start`'s display-only `label`.
///
/// `process_start` reuses `label` as its User-facing summary, so the same
/// Vault-scrubbing rule applies to it. Other tools' `label` fields are
/// semantic arguments and stay part of the identity.
#[must_use]
pub fn identity_arguments_for_tool<'a>(
    tool: &str,
    server: Option<Id>,
    arguments: &'a Value,
) -> Cow<'a, Value> {
    if server.is_some() || tool != PROCESS_START {
        return identity_arguments(server, arguments);
    }
    let Value::Object(entries) = arguments else {
        return Cow::Borrowed(arguments);
    };
    let strip_label = entries.contains_key("label");
    let strip_summary = entries.contains_key("summary");
    if !strip_label && !strip_summary {
        return Cow::Borrowed(arguments);
    }
    let mut entries = entries.clone();
    entries.remove("label");
    entries.remove("summary");
    Cow::Owned(Value::Object(entries))
}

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
/// A `browser_snapshot` reads page text, not screen pixels, so it never clears
/// the pixel re-observation lock a screen handoff or resize requires.
#[must_use]
pub fn clears_observation(name: &str) -> bool {
    name == SCREENSHOT || name == APP_OBSERVE || name == "app_snapshot"
}

/// A screenshot the `screenshot` tool took, or a `screen_act` returned, needs
/// recorded pixels. A Local app observation carries its observation as text,
/// with optional pixels when `app_observe` asked for a screenshot.
///
/// A `browser_snapshot` reads external page text, so it is always an
/// observation even without a picture.
#[must_use]
pub fn observes_screen(name: &str, has_picture: bool) -> bool {
    (matches!(name, SCREENSHOT | SCREEN_ACT) && has_picture)
        || name == APP_OBSERVE
        || name == "app_snapshot"
        || name == BROWSER_SNAPSHOT
}

/// Whether a tool is one of the current Local application-control tools.
#[must_use]
pub fn is_app(name: &str) -> bool {
    APP_NAMES.contains(&name)
}

/// Whether a tool is a current or retired Local application-control tool.
///
/// Approval classification, record replay, and screen predicates use this so
/// a recorded legacy `app_*` call keeps its screen semantics.
#[must_use]
pub fn is_app_tool(name: &str) -> bool {
    APP_NAMES.contains(&name) || LEGACY_APP_NAMES.contains(&name)
}

/// Whether an application tool only observes the desktop and changes nothing.
///
/// `app_windows` and `app_observe` are the current reads; `app_snapshot` is
/// the retired read kept for historical record replay. Approval classification
/// uses this so a legacy snapshot keeps the read path while every other
/// application action rides the machine's mutation policy.
#[must_use]
pub fn is_app_read(name: &str) -> bool {
    matches!(name, APP_WINDOWS | APP_OBSERVE | "app_snapshot")
}

/// Whether a successful screen call is an observation even without a picture.
///
/// A screenshot whose pixels match the last picture it returned is answered
/// with text only, and so is a `screen_act` whose trailing screenshot is
/// unchanged. Both are still fresh looks at the screen: the caller checks the
/// call's status before treating this as a successful observation. A
/// `screen_act` with `observe: false` returned no look and does not count.
#[must_use]
pub fn observes_screen_result(
    name: &str,
    arguments: &serde_json::Value,
    has_picture: bool,
) -> bool {
    match name {
        SCREENSHOT => true,
        SCREEN_ACT => {
            has_picture
                || arguments
                    .get("observe")
                    .and_then(serde_json::Value::as_bool)
                    != Some(false)
        }
        APP_OBSERVE | "app_snapshot" | BROWSER_SNAPSHOT => true,
        APP_ACT => {
            arguments
                .get("observe")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        }
        _ => false,
    }
}

/// Returns whether a tool works a Computer's screen.
#[must_use]
pub fn is_screen(name: &str) -> bool {
    SCREEN_NAMES.contains(&name) || is_app_tool(name) || BROWSER_NAMES.contains(&name)
}

/// Returns whether a tool works the Hosted browser semantic channel.
#[must_use]
pub fn is_browser(name: &str) -> bool {
    BROWSER_NAMES.contains(&name)
}

/// Returns whether a tool searches or reads the open web from the Space.
///
/// Both tools return page content the Space never produced, so every successful
/// call is an external read.
#[must_use]
pub fn is_web_tool(name: &str) -> bool {
    WEB_NAMES.contains(&name)
}

/// Returns whether a tool is one of the on-demand document tools.
///
/// All three run on a Computer, so each is a Computer tool: a lasting rule
/// may name it, it enters the visible process view, and a handoff keeps it.
#[must_use]
pub fn is_document(name: &str) -> bool {
    DOCUMENT_NAMES.contains(&name)
}

/// Returns whether a tool renders document pages as images.
#[must_use]
pub fn is_document_render(name: &str) -> bool {
    name == DOCUMENT_RENDER
}

/// Returns whether a tool converts a document to another format.
#[must_use]
pub fn is_document_convert(name: &str) -> bool {
    name == DOCUMENT_CONVERT
}

/// Returns whether a tool recalculates a workbook's formulas.
#[must_use]
pub fn is_document_recalculate(name: &str) -> bool {
    name == DOCUMENT_RECALCULATE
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
        // A note is optional display text, so surrounding whitespace and a
        // blank note are tolerated and normalized away; inner control
        // characters still fail `PlanEntry::validate` after the trim.
        let note = entry
            .note
            .map(|note| note.trim().to_owned())
            .filter(|note| !note.is_empty());
        let written = PlanEntry {
            title: entry.title,
            state: entry.state,
            note,
        };
        written.validate().map_err(|error| error.to_string())?;
        let title = written.title.trim().to_owned();
        if title.is_empty() {
            return Err("a plan entry needs a title".to_owned());
        }
        entries.push(PlanEntry {
            title,
            state: written.state,
            note: written.note,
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
    #[serde(default)]
    note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{
        MCP_ARGUMENT_KEYS, PROCESS_START, identity_arguments, identity_arguments_for_tool,
        sensitive_argument_key,
    };
    use crate::id::Id;
    use serde_json::json;
    use std::borrow::Cow;

    #[test]
    fn identity_arguments_ignores_a_builtin_display_summary_only() {
        let bare = json!({"command": "true"});
        assert!(matches!(
            identity_arguments(None, &bare),
            Cow::Borrowed(value) if value == &bare
        ));
        let with_summary = json!({"command": "true", "summary": "checking"});
        assert_eq!(
            identity_arguments(None, &with_summary).as_ref(),
            &json!({"command": "true"})
        );
        // Every other field still decides identity.
        assert_ne!(
            identity_arguments(None, &with_summary).as_ref(),
            &json!({"command": "false"})
        );
        // A non-object keeps its value and borrows it.
        let list = json!(["summary"]);
        assert!(matches!(
            identity_arguments(None, &list),
            Cow::Borrowed(value) if value == &list
        ));
    }

    #[test]
    fn an_mcp_calls_summary_is_part_of_its_identity() {
        let server = Id::new();
        let arguments = json!({"query": "docs", "summary": "searching"});
        assert!(matches!(
            identity_arguments(Some(server), &arguments),
            Cow::Borrowed(value) if value == &arguments
        ));
        assert_eq!(
            identity_arguments(Some(server), &arguments).as_ref(),
            &arguments
        );
    }

    #[test]
    fn a_process_starts_display_label_is_ignored_but_other_labels_are_not() {
        let start = json!({"command": "sleep 1", "label": "waiting"});
        assert_eq!(
            identity_arguments_for_tool(PROCESS_START, None, &start).as_ref(),
            &json!({"command": "sleep 1"})
        );
        let credential = json!({"name": "api", "label": "Deploy key"});
        assert_eq!(
            identity_arguments_for_tool("request_credential", None, &credential).as_ref(),
            &credential
        );
        let server = Id::new();
        assert_eq!(
            identity_arguments_for_tool(PROCESS_START, Some(server), &start).as_ref(),
            &start,
            "an MCP server's label and summary belong to the server"
        );
    }

    #[test]
    fn sensitive_mcp_keys_are_case_insensitive_and_keep_keyword_safe() {
        assert_eq!(
            MCP_ARGUMENT_KEYS,
            &[
                "query", "q", "keyword", "search", "url", "path", "title", "name"
            ]
        );
        for key in [
            "secret",
            "client_secret",
            "password",
            "passwd",
            "token",
            "access_token",
            "apikey",
            "apiKey",
            "api_key",
            "api-key",
            "authorization",
            "Authorization",
            "auth_header",
            "credential",
            "credentials",
            "cookie",
            "private",
            "private_key",
            "bearer",
            "bearerToken",
            "signature",
            "key",
            "KEY",
            "my_key",
            "my-key",
        ] {
            assert!(sensitive_argument_key(key), "{key} is sensitive");
        }
        for key in [
            "query", "q", "keyword", "search", "url", "path", "title", "name", "value", "limit",
            "zebra", "note",
        ] {
            assert!(!sensitive_argument_key(key), "{key} is safe");
        }
    }
}
