//! The single authority for what a recorded action shows in a Run's process
//! view: its one-line summary and its short deterministic result cue.
//!
//! Every reader — live Run state, the projection snapshot used by list and
//! Message summaries, and the trace a Run details view reads — goes through
//! this module, so the same action reads the same way everywhere.

use std::collections::HashMap;

use neha::computer::ResolvedAppTarget;
use neha::id::Id;
use neha::record::ActionStatus;
use neha::tool::{MCP_ARGUMENT_KEYS, MCP_FALLBACK_MAX_CHARS, sensitive_argument_key};
use neha_bot::ports::BotLinksPort;
use neha_bot::run::redaction::{VAULT_WITHHELD_FAILURE, VAULT_WITHHELD_SUCCESS};
use neha_loop::tools;
use serde_json::Value;

use neha_record::state::{ActionView, State};
use neha_record_sql::store::read::RunActionTool;

/// The longest general action summary, in characters.
const SUMMARY_CHARS: usize = 180;
/// The longest first line of a `shell` command, in characters.
const SHELL_SUMMARY_CHARS: usize = 80;
/// The longest file path summary, in characters.
const FILE_PATH_CHARS: usize = 120;
/// The longest MCP argument value kept inside a summary, in characters.
const MCP_VALUE_CHARS: usize = 60;
/// The longest window title shown beside an application name, in characters.
const APP_WINDOW_TITLE_CHARS: usize = 40;

/// The display strings derived for one action.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Charms {
    pub summary: Option<String>,
    pub result_hint: Option<String>,
}

/// The process labels a Run's `process_start` calls gave their sessions.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProcessLabels {
    sessions: HashMap<String, String>,
}

/// The live Computer links and Run identity a summary resolves an app target
/// from.
///
/// `home` is the Run's Home Computer, used when the action itself names none,
/// matching how dispatch resolves `action.computer.unwrap_or(home)`. A caller
/// without links passes `None` and gets the handle-free fallback labels.
pub(crate) struct AppSummaryContext<'a> {
    pub links: &'a dyn BotLinksPort,
    pub bot: Id,
    pub home: Option<Id>,
}

impl ProcessLabels {
    /// Builds the session-to-label map from one Run's live actions.
    pub(crate) fn from_actions(actions: &[ActionView]) -> Self {
        let mut labels = Self::default();
        for action in actions {
            if action.server.is_none() && action.tool == tools::PROCESS_START {
                let session = (action.status == ActionStatus::Succeeded
                    && !action.truncated
                    && action.omitted_bytes == 0)
                    .then(|| process_session_from_output(&action.output))
                    .flatten();
                labels.insert(
                    session.as_deref(),
                    model_intent(&action.tool, &action.arguments),
                );
            }
        }
        labels
    }

    /// Builds the session-to-label map from one Run's projected actions.
    pub(crate) fn from_snapshots(actions: &[RunActionTool]) -> Self {
        let mut labels = Self::default();
        for action in actions {
            if action.server.is_none() && action.tool == tools::PROCESS_START {
                labels.insert(action.process_session.as_deref(), snapshot_intent(action));
            }
        }
        labels
    }

    fn insert(&mut self, session: Option<&str>, label: Option<String>) {
        let Some(session) = session.map(str::trim).filter(|session| !session.is_empty()) else {
            return;
        };
        match label {
            Some(label) => {
                self.sessions.insert(session.to_owned(), label);
            }
            None => {
                self.sessions.remove(session);
            }
        }
    }

    fn label(&self, session: Option<&str>) -> Option<String> {
        let session = session?.trim();
        if session.is_empty() {
            return None;
        }
        self.sessions.get(session).cloned()
    }
}

/// Returns the session a complete `process_start` result names.
fn process_session_from_output(output: &str) -> Option<String> {
    let value: Value = serde_json::from_str(output).ok()?;
    let session = value.get("session")?.as_str()?.trim();
    (!session.is_empty()).then(|| session.to_owned())
}

/// Derives the visible summary and result cue of one live or detail action.
pub(crate) fn for_action(
    state: &State,
    action: &ActionView,
    process_labels: &ProcessLabels,
    app: Option<&AppSummaryContext<'_>>,
) -> Charms {
    let complete_output = (action.status == ActionStatus::Succeeded
        && !action.truncated
        && action.omitted_bytes == 0)
        .then_some(action.output.as_str());
    let summary = match action.server {
        Some(server) => mcp_summary(state, server, &action.tool, Some(&action.arguments)),
        None => model_intent(&action.tool, &action.arguments)
            .or_else(|| builtin_summary(state, action, process_labels, app)),
    };
    let result_hint = result_hint_for(
        action.server,
        &action.tool,
        action.status,
        action.shell.as_ref().and_then(|shell| shell.exit_code),
        complete_output,
    );
    Charms {
        summary,
        result_hint,
    }
}

/// Derives the visible summary and result cue of one projected action.
///
/// The projection carries the small extracted summary fields plus the older
/// path/command/script hints, so the same rules work without a size limit on
/// the call's arguments or a complete listing.
///
/// The projection carries no app arguments to resolve, so the app tools keep
/// their handle-free default labels; the context stays in the signature so
/// both summary paths are called the same way.
pub(crate) fn for_snapshot(
    state: &State,
    action: &RunActionTool,
    process_labels: &ProcessLabels,
    _app: Option<&AppSummaryContext<'_>>,
) -> Charms {
    let summary = match action.server {
        Some(server) => mcp_summary_value(state, server, &action.tool, action.mcp_arg.as_deref()),
        None => {
            snapshot_intent(action).or_else(|| snapshot_builtin_summary(action, process_labels))
        }
    };
    let result_hint = result_hint_for(
        action.server,
        &action.tool,
        action.status,
        action.exit_code,
        action.listing_output.as_deref(),
    );
    Charms {
        summary,
        result_hint,
    }
}

/// Returns whether an action's tool is part of a Run's visible process view.
///
/// Computer, web search/fetch, screen, app, process, skill, Space management,
/// Automation, transfer, handoff, task, takeover, and MCP work are all
/// visible; internal Record mechanisms, loaders, subagents, credentials, and
/// questions are not.
pub(crate) fn visible_tool(tool: &str, server: Option<Id>) -> bool {
    server.is_some()
        || tools::is_computer(tool)
        || tools::is_web(tool)
        || tools::is_automation(tool)
        || tools::is_space_management(tool)
        || tools::is_self_container(tool)
        || tools::is_task(tool)
        || tools::is_control_request(tool)
        // Historical runs recorded before the rename keep their visible process step.
        || tool == "request_takeover"
        || tool == "space_create_invite"
        || matches!(
            tool,
            tools::RUN_SKILL_SCRIPT
                | tools::SKILL
                | tools::LIST_COMPUTERS
                | tools::TRANSFER_FILE
                | tools::HANDOFF_TO_BOT
        )
}

/// Returns the cleaned model intent a built-in call carried, if any.
fn model_intent(tool: &str, arguments: &Value) -> Option<String> {
    let key = if tool == tools::PROCESS_START {
        "label"
    } else if tools::takes_summary(tool) {
        "summary"
    } else {
        return None;
    };
    intent_text(arguments.get(key).and_then(Value::as_str))
}

/// Returns the projected model intent a snapshot carried, if any.
fn snapshot_intent(action: &RunActionTool) -> Option<String> {
    if action.tool == tools::PROCESS_START || tools::takes_summary(&action.tool) {
        intent_text(action.intent.as_deref())
    } else {
        None
    }
}

/// Normalizes an already-scrubbed intent phrase into a bounded single line.
fn intent_text(text: Option<&str>) -> Option<String> {
    let text = text?.trim();
    if text.is_empty() {
        return None;
    }
    Some(clipped(&one_line(text), tools::MAX_SUMMARY_CHARS))
}

/// Applies the deterministic built-in rules to one live action.
fn builtin_summary(
    state: &State,
    action: &ActionView,
    process_labels: &ProcessLabels,
    app: Option<&AppSummaryContext<'_>>,
) -> Option<String> {
    let arguments = &action.arguments;
    let app_target = || {
        let app = app?;
        let computer = action.computer.or(app.home)?;
        app.links.resolve_app_target(computer, app.bot, arguments)
    };
    match action.tool.as_str() {
        tools::READ_FILE | tools::WRITE_FILE | tools::EDIT_FILE | tools::LIST_FILES => {
            file_path_summary(argument_str(arguments, "path"))
        }
        tools::TRANSFER_FILE => transfer_summary(
            argument_str(arguments, "from_path"),
            argument_str(arguments, "to_path"),
        ),
        tools::RUN_SKILL_SCRIPT => {
            let skill = action
                .skill
                .and_then(|skill| state.skill(skill))
                .map(|skill| skill.name.as_str())
                .filter(|name| !name.trim().is_empty())
                .or_else(|| argument_str(arguments, "skill"));
            let script = argument_str(arguments, "script")
                .map(str::trim)
                .filter(|script| !script.is_empty())
                .or_else(|| {
                    action
                        .script
                        .as_deref()
                        .map(str::trim)
                        .filter(|script| !script.is_empty())
                });
            skill_script_summary(skill, script)
        }
        tools::SKILL => single_line_summary(argument_str(arguments, "name")),
        tools::PRESENT_CARD | tools::PRESENT_TASK_STATUS | tools::PRESENT_WIDGET => {
            single_line_summary(argument_str(arguments, "title"))
        }
        tools::SHELL => shell_summary(argument_str(arguments, "command")),
        tools::SCREEN_ACT => screen_act_summary(arguments),
        tools::BROWSER_NAVIGATE => browser_navigate_summary(arguments),
        tools::BROWSER_SNAPSHOT => browser_snapshot_summary(arguments),
        tools::BROWSER_ACT => browser_act_summary(arguments),
        tools::WEB_FETCH => single_line_summary(
            argument_str(arguments, "url")
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .map(masked_browser_url)
                .as_deref(),
        ),
        tools::WEB_SEARCH => single_line_summary(argument_str(arguments, "query")),
        tools::APP_WINDOWS => Some("List app windows".to_owned()),
        tools::APP_OBSERVE => Some(app_observe_summary(app_target().as_ref())),
        tools::APP_ACT => Some(app_act_summary(arguments, app_target().as_ref())),
        "app_snapshot" => app_snapshot_summary(arguments),
        "app_click" | "app_type" | "app_set_value" | "app_scroll" => app_target_summary(arguments),
        tools::PROCESS_READ | tools::PROCESS_WRITE | tools::PROCESS_STOP => {
            process_labels.label(argument_str(arguments, "session_id"))
        }
        // A secret-typing tool never names its Vault entry or field, and a
        // process start without a label has no deterministic description.
        tools::APP_TYPE_SECRET | tools::PROCESS_START => None,
        _ => None,
    }
}

/// Applies the deterministic built-in rules to one projected action.
fn snapshot_builtin_summary(
    action: &RunActionTool,
    process_labels: &ProcessLabels,
) -> Option<String> {
    match action.tool.as_str() {
        tools::READ_FILE | tools::WRITE_FILE | tools::EDIT_FILE | tools::LIST_FILES => {
            file_path_summary(action.path.as_deref())
        }
        tools::TRANSFER_FILE => {
            transfer_summary(action.from_path.as_deref(), action.to_path.as_deref())
        }
        tools::RUN_SKILL_SCRIPT => {
            skill_script_summary(action.skill_arg.as_deref(), action.script.as_deref())
        }
        tools::SKILL => single_line_summary(action.skill_arg.as_deref()),
        tools::SHELL => shell_summary(action.command.as_deref()),
        tools::SCREEN_ACT => screen_act_snapshot_summary(action.screen_kinds.as_deref()),
        tools::BROWSER_NAVIGATE => browser_navigate_snapshot_summary(action.browser_url.as_deref()),
        tools::BROWSER_SNAPSHOT => {
            browser_snapshot_snapshot_summary(action.browser_query.as_deref())
        }
        tools::BROWSER_ACT => browser_act_snapshot_summary(action.browser_kinds.as_deref()),
        tools::WEB_FETCH => single_line_summary(
            action
                .browser_url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .map(masked_browser_url)
                .as_deref(),
        ),
        tools::WEB_SEARCH => single_line_summary(action.browser_query.as_deref()),
        tools::APP_WINDOWS => Some("List app windows".to_owned()),
        tools::APP_OBSERVE => Some("Observe app".to_owned()),
        tools::APP_ACT => Some("App action".to_owned()),
        tools::PROCESS_READ | tools::PROCESS_WRITE | tools::PROCESS_STOP => {
            process_labels.label(action.process_session.as_deref())
        }
        // A secret-typing tool never names its Vault entry or field, and a
        // process start without a label has no deterministic description.
        tools::APP_TYPE_SECRET | tools::PROCESS_START => None,
        _ => None,
    }
}

/// Formats an MCP call from its server name, tool name, and parsed arguments.
fn mcp_summary(state: &State, server: Id, tool: &str, arguments: Option<&Value>) -> Option<String> {
    let value = arguments.and_then(mcp_argument);
    mcp_summary_value(state, server, tool, value.as_deref())
}

/// Formats an MCP call from its server name, tool name, and extracted value.
fn mcp_summary_value(state: &State, server: Id, tool: &str, value: Option<&str>) -> Option<String> {
    let server_name = state
        .mcps
        .iter()
        .find(|view| view.server == server)
        .map(|view| view.name.trim())
        .filter(|name| !name.is_empty())
        .map_or_else(
            || {
                if neha::computer::is_computer_mcp_server(server) {
                    "computer MCP".to_owned()
                } else {
                    server.to_string()
                }
            },
            |name| name.to_owned(),
        );
    let mut text = format!("{server_name} / {tool}");
    if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
        text.push_str(" · ");
        text.push_str(&clipped(&one_line(value), MCP_VALUE_CHARS));
    }
    Some(clipped(&one_line(&text), SUMMARY_CHARS))
}

/// Extracts the most descriptive non-sensitive scalar argument from an MCP
/// call's arguments.
///
/// The semantic keys are tried first in priority order. Fallback scalars in
/// key order must not come from a sensitive key and must be short enough to
/// be a display phrase, so a long or secret-bearing field is skipped rather
/// than shown or truncated.
fn mcp_argument(arguments: &Value) -> Option<String> {
    let object = arguments.as_object()?;
    for &key in MCP_ARGUMENT_KEYS {
        if let Some(value) = object.get(key).and_then(scalar_text) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    for (key, value) in object {
        if sensitive_argument_key(key) {
            continue;
        }
        let Some(value) = scalar_text(value) else {
            continue;
        };
        if value.chars().count() > MCP_FALLBACK_MAX_CHARS {
            continue;
        }
        let value = value.trim();
        if !value.is_empty() {
            return Some(value.to_owned());
        }
    }
    None
}

/// Returns the text of one JSON string, number, or boolean scalar.
fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

/// Reads one string field of a tool's arguments.
fn argument_str<'a>(arguments: &'a Value, key: &str) -> Option<&'a str> {
    arguments.get(key).and_then(Value::as_str)
}

/// Summarizes a file tool by the path it named.
fn file_path_summary(path: Option<&str>) -> Option<String> {
    let path = path?.trim();
    if path.is_empty() {
        return None;
    }
    Some(clipped(&one_line(path), FILE_PATH_CHARS))
}

/// Summarizes a skill or other named call by its trimmed name.
fn single_line_summary(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    Some(clipped(&one_line(value), SUMMARY_CHARS))
}

/// Summarizes a `transfer_file` call by the source and destination file names.
fn transfer_summary(from: Option<&str>, to: Option<&str>) -> Option<String> {
    let from = from.and_then(path_basename);
    let to = to.and_then(path_basename);
    let text = match (from, to) {
        (Some(from), Some(to)) => format!("{from} → {to}"),
        (Some(from), None) => from,
        (None, Some(to)) => to,
        (None, None) => return None,
    };
    Some(clipped(&one_line(&text), SUMMARY_CHARS))
}

/// Returns the last non-empty path component of either path separator family.
fn path_basename(path: &str) -> Option<String> {
    let path = path.trim().trim_end_matches(['/', '\\']);
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    if name.is_empty() {
        return None;
    }
    Some(name.to_owned())
}

/// Summarizes a `run_skill_script` or `skill` call from its skill and script
/// names.
fn skill_script_summary(skill: Option<&str>, script: Option<&str>) -> Option<String> {
    let skill = skill.map(str::trim).filter(|skill| !skill.is_empty());
    let script = script.map(str::trim).filter(|script| !script.is_empty());
    let text = match (skill, script) {
        (Some(skill), Some(script)) => format!("{skill} / {script}"),
        (Some(skill), None) => skill.to_owned(),
        (None, Some(script)) => script.to_owned(),
        (None, None) => return None,
    };
    Some(clipped(&one_line(&text), SUMMARY_CHARS))
}

/// Summarizes a `shell` call by the first non-empty command line.
fn shell_summary(command: Option<&str>) -> Option<String> {
    let line = command?
        .lines()
        .find(|line| !line.trim().is_empty())?
        .trim();
    if line.is_empty() {
        return None;
    }
    Some(clipped(&one_line(line), SHELL_SUMMARY_CHARS))
}

/// Summarizes a `screen_act` batch by the kinds of its first actions only;
/// coordinates and typed text never enter a summary.
fn screen_act_summary(arguments: &Value) -> Option<String> {
    let actions = arguments.get("actions")?.as_array()?;
    if actions.is_empty() {
        return None;
    }
    let kinds: Vec<&str> = actions
        .iter()
        .take(4)
        .map(|action| {
            action
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or_default()
        })
        .collect();
    screen_summary_from_kinds(&kinds)
}

/// Summarizes a `browser_navigate` call by its validated URL.
fn browser_navigate_summary(arguments: &Value) -> Option<String> {
    let url = argument_str(arguments, "url").unwrap_or_default().trim();
    if url.is_empty() {
        return Some("Open page".to_owned());
    }
    let url = masked_browser_url(url);
    Some(clipped(
        &one_line(&format!("open {}", clipped(&url, 80))),
        SUMMARY_CHARS,
    ))
}

/// Summarizes a `browser_snapshot` call by its optional query.
fn browser_snapshot_summary(arguments: &Value) -> Option<String> {
    let query = argument_str(arguments, "query").unwrap_or_default().trim();
    if query.is_empty() {
        return Some("Browser snapshot".to_owned());
    }
    Some(clipped(
        &one_line(&format!(
            "browser snapshot matching \"{}\"",
            clipped(query, 60)
        )),
        SUMMARY_CHARS,
    ))
}

/// Summarizes one `browser_act` batch by its first action kinds.
fn browser_act_summary(arguments: &Value) -> Option<String> {
    let Some(actions) = arguments.get("actions").and_then(Value::as_array) else {
        return Some("Browser action".to_owned());
    };
    if actions.is_empty() {
        return Some("Browser action".to_owned());
    }
    let mut parts: Vec<String> = actions
        .iter()
        .take(3)
        .map(|action| {
            let kind = action
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("action");
            match kind {
                "fill_secret" => {
                    // A Vault entry name never appears in a Run summary.
                    "fill secret".to_owned()
                }
                "click" | "fill" | "type" | "select" | "upload" => {
                    let target = argument_str(action, "target").unwrap_or_default();
                    if target.is_empty() {
                        kind.to_owned()
                    } else {
                        format!("{kind} {target}")
                    }
                }
                "press" => format!("press {}", argument_str(action, "key").unwrap_or_default()),
                "scroll" => format!(
                    "scroll {}",
                    argument_str(action, "direction").unwrap_or_default()
                ),
                "switch_tab" => format!(
                    "switch tab {}",
                    action
                        .get("index")
                        .and_then(scalar_text)
                        .unwrap_or_default()
                ),
                other => other.to_owned(),
            }
        })
        .collect();
    if actions.len() > parts.len() {
        parts.push("…".to_owned());
    }
    Some(clipped(
        &one_line(&format!("Browser: {}", parts.join(" → "))),
        SUMMARY_CHARS,
    ))
}

/// Summarizes a projected `browser_navigate` call from its URL.
fn browser_navigate_snapshot_summary(url: Option<&str>) -> Option<String> {
    let url = url.unwrap_or_default().trim();
    if url.is_empty() {
        return Some("Open page".to_owned());
    }
    let url = masked_browser_url(url);
    Some(clipped(
        &one_line(&format!("open {}", clipped(&url, 80))),
        SUMMARY_CHARS,
    ))
}

/// Returns a browser URL that a Run summary may show.
///
/// Userinfo is dropped and query/fragment values under credential-like keys
/// (or matching the shared redaction rules) are replaced with `[redacted]`.
/// Ordinary path and non-sensitive query values stay readable so the summary
/// still identifies the page; a malformed URL falls back to the shared text
/// redaction rather than passing through raw.
fn masked_browser_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return neha::redact::mask(url);
    };
    let authority_start = scheme_end + 3;
    let authority_end = url[authority_start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |offset| authority_start + offset);
    let mut authority = &url[authority_start..authority_end];
    if let Some(userinfo_end) = authority.rfind('@') {
        authority = &authority[userinfo_end + 1..];
    }
    let mut masked = String::with_capacity(url.len());
    masked.push_str(&url[..authority_start]);
    masked.push_str(authority);
    masked.push_str(&mask_url_parameters(&url[authority_end..]));
    neha::redact::mask(&masked)
}

/// Masks sensitive values in a URL's query and fragment without losing the
/// path or harmless parameters.
fn mask_url_parameters(rest: &str) -> String {
    let Some(parameters_start) = rest.find(['?', '#']) else {
        return rest.to_owned();
    };
    let mut output = String::with_capacity(rest.len());
    output.push_str(&rest[..parameters_start]);
    let tail = &rest[parameters_start..];
    let (query, fragment) = match tail.find('#') {
        Some(index) => (&tail[..index], Some(&tail[index + 1..])),
        None => (tail, None),
    };
    if let Some(parameters) = query.strip_prefix('?') {
        output.push('?');
        output.push_str(&mask_parameter_list(parameters));
    } else {
        output.push_str(query);
    }
    if let Some(fragment) = fragment {
        output.push('#');
        if fragment.contains('=') {
            output.push_str(&mask_parameter_list(fragment));
        } else {
            output.push_str(fragment);
        }
    }
    output
}

/// Replaces credential-like values in one `&`-separated parameter list.
fn mask_parameter_list(parameters: &str) -> String {
    let mut output = String::with_capacity(parameters.len());
    let mut start = 0;
    for (index, character) in parameters.char_indices() {
        if character == '&' || character == ';' {
            output.push_str(&mask_parameter(&parameters[start..index]));
            output.push(character);
            start = index + character.len_utf8();
        }
    }
    output.push_str(&mask_parameter(&parameters[start..]));
    output
}

/// Masks one query parameter while leaving a non-sensitive value readable.
fn mask_parameter(pair: &str) -> String {
    let Some((key, value)) = pair.split_once('=') else {
        return pair.to_owned();
    };
    if sensitive_query_key(key) {
        format!("{key}=[redacted]")
    } else {
        format!("{key}={}", neha::redact::mask(value))
    }
}

/// Whether a query or fragment parameter name may carry a credential.
fn sensitive_query_key(key: &str) -> bool {
    let key = decode_query_key(key);
    let key = key.trim().to_ascii_lowercase();
    sensitive_argument_key(&key)
        || matches!(
            key.as_str(),
            "pass" | "pwd" | "code" | "session" | "sessionid" | "sid" | "sig"
        )
}

/// Decodes percent escapes in a parameter name before sensitivity checks, so
/// `access%5Ftoken` is treated like `access_token`.
fn decode_query_key(key: &str) -> String {
    let bytes = key.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (
                (bytes[index + 1] as char).to_digit(16),
                (bytes[index + 2] as char).to_digit(16),
            )
        {
            decoded.push((high * 16 + low) as u8);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Summarizes a projected `browser_snapshot` call from its query.
fn browser_snapshot_snapshot_summary(query: Option<&str>) -> Option<String> {
    let query = query.unwrap_or_default().trim();
    if query.is_empty() {
        return Some("Browser snapshot".to_owned());
    }
    Some(clipped(
        &one_line(&format!(
            "browser snapshot matching \"{}\"",
            clipped(query, 60)
        )),
        SUMMARY_CHARS,
    ))
}

/// Summarizes a projected `browser_act` batch from its first action kinds.
///
/// Targets, typed text, file paths, and Vault entry or field names never
/// travel in the projection, so the summary names only the action kinds.
fn browser_act_snapshot_summary(browser_kinds: Option<&str>) -> Option<String> {
    let browser_kinds = browser_kinds?;
    let kinds: Vec<&str> = browser_kinds.split('|').collect();
    let mut parts: Vec<String> = kinds
        .iter()
        .take(3)
        .filter_map(|kind| {
            let kind = kind.trim();
            (!kind.is_empty()).then(|| browser_action_kind(kind).to_owned())
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    if kinds.get(3).is_some_and(|kind| !kind.trim().is_empty()) {
        parts.push("…".to_owned());
    }
    Some(clipped(
        &one_line(&format!("Browser: {}", parts.join(" → "))),
        SUMMARY_CHARS,
    ))
}

/// Maps one browser action kind to its readable verb.
fn browser_action_kind(kind: &str) -> &str {
    match kind {
        "fill_secret" => "fill secret",
        "switch_tab" => "switch tab",
        other => other,
    }
}

/// Summarizes a projected `screen_act` call from its `|`-joined action kinds.
fn screen_act_snapshot_summary(screen_kinds: Option<&str>) -> Option<String> {
    let screen_kinds = screen_kinds?;
    let kinds: Vec<&str> = screen_kinds.split('|').collect();
    screen_summary_from_kinds(&kinds)
}

/// Builds the one `screen_act` summary from the first four action kinds.
fn screen_summary_from_kinds(kinds: &[&str]) -> Option<String> {
    let mut parts: Vec<String> = kinds
        .iter()
        .take(3)
        .filter_map(|kind| {
            let kind = kind.trim();
            (!kind.is_empty()).then(|| screen_action_kind(kind).to_owned())
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    if kinds.get(3).is_some_and(|kind| !kind.trim().is_empty()) {
        parts.push("…".to_owned());
    }
    Some(clipped(&one_line(&parts.join(" → ")), SUMMARY_CHARS))
}

/// Builds the readable action chain of an `app_act` batch from its first
/// action kinds only, matching `screen_act`: coordinates, typed text, targets,
/// and Vault entry or field names never enter a Run summary.
fn app_act_action_chain(arguments: &Value) -> Option<String> {
    let actions = arguments.get("actions")?.as_array()?;
    if actions.is_empty() {
        return None;
    }
    let kinds: Vec<&str> = actions
        .iter()
        .take(4)
        .map(|action| {
            action
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or_default()
        })
        .collect();
    let mut parts: Vec<String> = kinds
        .iter()
        .take(3)
        .filter_map(|kind| {
            let kind = kind.trim();
            (!kind.is_empty()).then(|| app_action_kind(kind).to_owned())
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    if kinds.get(3).is_some_and(|kind| !kind.trim().is_empty()) {
        parts.push("…".to_owned());
    }
    Some(clipped(&one_line(&parts.join(" → ")), SUMMARY_CHARS))
}

/// Summarizes an `app_act` batch by the resolved application and its action
/// chain.
///
/// A resolved target names the real application; without one the chain stands
/// alone, and a call with neither reads as the generic `"App action"`.
fn app_act_summary(arguments: &Value, target: Option<&ResolvedAppTarget>) -> String {
    let chain = app_act_action_chain(arguments);
    let name = target
        .map(|target| target.app_name.trim())
        .filter(|name| !name.is_empty());
    let text = match (name, chain) {
        (Some(name), Some(chain)) => format!("{name} · {chain}"),
        (Some(name), None) => name.to_owned(),
        (None, Some(chain)) => chain,
        (None, None) => return "App action".to_owned(),
    };
    clipped(&one_line(&text), SUMMARY_CHARS)
}

/// Maps one `app_act` action kind to its readable verb.
fn app_action_kind(kind: &str) -> &str {
    match kind {
        "double_click" => "double click",
        "right_click" => "right click",
        "type_secret" => "type secret",
        "set_value" => "set value",
        "select_text" => "select text",
        "perform_action" => "perform action",
        other => other,
    }
}

/// Summarizes an `app_observe` call by its resolved application and window
/// title.
///
/// The live handles (`app-1`, `window w1`, `@obs-1`) never enter a summary: a
/// call the live cache cannot resolve reads as the generic `"Observe app"`.
fn app_observe_summary(target: Option<&ResolvedAppTarget>) -> String {
    let Some(target) = target else {
        return "Observe app".to_owned();
    };
    let name = target.app_name.trim();
    if name.is_empty() {
        return "Observe app".to_owned();
    }
    let title = target
        .window_title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(|title| clipped(&one_line(title), APP_WINDOW_TITLE_CHARS));
    match title {
        Some(title) => clipped(&one_line(&format!("{name} · {title}")), SUMMARY_CHARS),
        None => clipped(&one_line(name), SUMMARY_CHARS),
    }
}

/// Summarizes a legacy `app_snapshot` call without exposing its window ref.
///
/// The retired shape names only a window handle, which is not a user-facing
/// target; the generic observation label stands in for it.
fn app_snapshot_summary(_arguments: &Value) -> Option<String> {
    Some("Observe app".to_owned())
}

/// Summarizes a legacy per-action call by a handle-free generic label.
///
/// Its target is an opaque `@snap-...` or window ref (typed text and
/// replacement values never enter the summary), so the row names the action
/// instead of the live handle.
fn app_target_summary(_arguments: &Value) -> Option<String> {
    Some("App action".to_owned())
}

/// Maps one `screen_act` action kind to its readable verb.
fn screen_action_kind(kind: &str) -> &str {
    match kind {
        "left_click" => "click",
        "double_click" => "double click",
        "triple_click" => "triple click",
        "right_click" => "right click",
        "mouse_move" => "move",
        "left_click_drag" => "drag",
        "left_mouse_down" => "press",
        "left_mouse_up" => "release",
        "type" => "type",
        "type_secret" => "type secret",
        "key" => "key",
        "scroll" => "scroll",
        "cursor_position" => "cursor position",
        "wait" => "wait",
        other => other,
    }
}

/// Returns the deterministic result cue of one built-in action.
fn result_hint_for(
    server: Option<Id>,
    tool: &str,
    status: ActionStatus,
    exit_code: Option<i32>,
    complete_output: Option<&str>,
) -> Option<String> {
    if server.is_some() {
        return None;
    }
    if tool == tools::SHELL {
        return exit_hint(exit_code);
    }
    if status != ActionStatus::Succeeded {
        return None;
    }
    let output = complete_output?;
    // Withheld results are a single neutral sentence, not a listing to count.
    if output == VAULT_WITHHELD_SUCCESS || output == VAULT_WITHHELD_FAILURE {
        return None;
    }
    match tool {
        tools::LIST_FILES => Some(count_hint(
            output
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count(),
            "entry",
            "entries",
        )),
        tools::LIST_COMPUTERS | tools::SPACE_LIST_COMPUTERS => {
            json_array_count(output, "computers", "computer", "computers")
        }
        tools::SPACE_LIST_BOTS => json_array_count(output, "bots", "bot", "bots"),
        tools::PROCESS_LIST => json_array_count(output, "sessions", "session", "sessions"),
        _ => None,
    }
}

/// Formats a non-zero process exit code as a short result cue.
fn exit_hint(exit_code: Option<i32>) -> Option<String> {
    exit_code
        .filter(|code| *code != 0)
        .map(|code| format!("exit {code}"))
}

/// Counts one complete JSON array result field (`computers` or `bots`).
fn json_array_count(output: &str, field: &str, singular: &str, plural: &str) -> Option<String> {
    let value: Value = serde_json::from_str(output).ok()?;
    let count = value.get(field)?.as_array()?.len();
    Some(count_hint(count, singular, plural))
}

/// Formats one counted result cue in the singular or plural.
fn count_hint(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

/// Folds control characters into single spaces so a summary stays one line.
pub(crate) fn one_line(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Clips text to at most `maximum` characters, marking a cut with an ellipsis.
pub(crate) fn clipped(text: &str, maximum: usize) -> String {
    if text.chars().count() <= maximum {
        return text.to_owned();
    }
    let mut result = text
        .chars()
        .take(maximum.saturating_sub(1))
        .collect::<String>();
    result.push('…');
    result
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::{ActionStatus, McpScope, ShellOutput, SkillLibrary};
    use neha::seq::Seq;
    use serde_json::{Value, json};

    use super::{
        AppSummaryContext, Charms, ProcessLabels, clipped, for_action as live_charms,
        for_snapshot as snapshot_charms, mcp_argument, one_line, visible_tool,
    };
    use neha::tool::sensitive_argument_key;
    use neha_bot::run::redaction::{VAULT_WITHHELD_FAILURE, VAULT_WITHHELD_SUCCESS};
    use neha_record::state::{ActionView, McpServerView, SkillView, State};
    use neha_record_sql::store::read::RunActionTool;

    fn action(tool: &str, arguments: Value) -> ActionView {
        ActionView {
            id: Id::new(),
            step: 1,
            tool: tool.to_owned(),
            arguments,
            server: None,
            computer: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: ActionStatus::Succeeded,
            output: String::new(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            refused_reason: None,
            refused_computer: None,
        }
    }

    fn exited(mut action: ActionView, code: i32) -> ActionView {
        action.shell = Some(Box::new(ShellOutput {
            exit_code: Some(code),
            stdout_sha256: String::new(),
            stdout: action.output.clone(),
            stdout_truncated: false,
            stdout_complete: true,
        }));
        action
    }

    fn snapshot(tool: &str) -> RunActionTool {
        RunActionTool {
            tool: tool.to_owned(),
            server: None,
            path: None,
            status: ActionStatus::Succeeded,
            intent: None,
            screen_kinds: None,
            browser_url: None,
            browser_query: None,
            browser_kinds: None,
            mcp_arg: None,
            skill_arg: None,
            from_path: None,
            to_path: None,
            command: None,
            process_session: None,
            exit_code: None,
            script: None,
            listing_output: None,
            created_bot: None,
            instructions_bot: None,
            error: None,
        }
    }

    fn state_with_mcp(server: Id, name: &str) -> State {
        let mut state = State::default();
        state.mcps.push(McpServerView {
            server,
            name: name.to_owned(),
            url: Some("https://example.com/mcp".to_owned()),
            command: None,
            args: Vec::new(),
            env: Default::default(),
            cwd: None,
            data_cwd: false,
            scope: McpScope::Space,
            user: None,
            by: Id::new(),
            plugin: None,
            headers: Default::default(),
            oauth_client: None,
            user_oauth_clients: Default::default(),
            auth_required: false,
            seq: Seq::ZERO,
        });
        state
    }

    fn state_with_skill(id: Id, name: &str) -> State {
        let mut state = State::default();
        state.skills.push(SkillView {
            id,
            library: SkillLibrary::Space,
            bot: None,
            name: name.to_owned(),
            description: String::new(),
            body: String::new(),
            scripts: Vec::new(),
            script_safety_history: Default::default(),
            references: Vec::new(),
            assets: Vec::new(),
            by: Id::new(),
            plugin: None,
            seq: Seq::ZERO,
        });
        state
    }

    fn summary(state: &State, action: &ActionView) -> Option<String> {
        for_action(state, action).summary
    }

    fn hint(state: &State, action: &ActionView) -> Option<String> {
        for_action(state, action).result_hint
    }

    fn for_action(state: &State, action: &ActionView) -> Charms {
        live_charms(state, action, &ProcessLabels::default(), None)
    }

    fn for_snapshot(state: &State, action: &RunActionTool) -> Charms {
        snapshot_charms(state, action, &ProcessLabels::default(), None)
    }

    #[test]
    fn model_intent_wins_over_rules_and_blank_or_non_string_values_are_ignored() {
        let state = State::default();
        let shell = action(
            "shell",
            json!({"command": "ls -la", "summary": "  检查目录  "}),
        );
        assert_eq!(summary(&state, &shell).as_deref(), Some("检查目录"));
        assert_eq!(
            summary(
                &state,
                &action("shell", json!({"command": "ls -la", "summary": " \n\t "}))
            )
            .as_deref(),
            Some("ls -la")
        );
        assert_eq!(
            summary(
                &state,
                &action("shell", json!({"command": "ls -la", "summary": 42}))
            )
            .as_deref(),
            Some("ls -la")
        );
        // Only broad tools accept the argument, so another tool ignores it.
        assert_eq!(
            summary(
                &state,
                &action("read_file", json!({"path": "notes.md", "summary": "阅读"}))
            )
            .as_deref(),
            Some("notes.md")
        );
        // A screen batch also prefers the model's intent phrase.
        assert_eq!(
            summary(
                &state,
                &action(
                    "screen_act",
                    json!({"summary": "点击登录按钮", "actions": [{"kind": "left_click", "x": 1, "y": 2}]})
                )
            )
            .as_deref(),
            Some("点击登录按钮")
        );
        // `process_start` uses its label, not a `summary` argument.
        assert_eq!(
            summary(
                &state,
                &action(
                    "process_start",
                    json!({"label": "启动服务", "summary": "ignored"})
                )
            )
            .as_deref(),
            Some("启动服务")
        );
        assert_eq!(
            summary(
                &state,
                &action(
                    "process_start",
                    json!({"label": " \t ", "command": "sleep 9"})
                )
            ),
            None
        );
        assert_eq!(
            summary(
                &state,
                &action("process_start", json!({"label": 7, "command": "sleep 9"}))
            ),
            None
        );
        let large_process = action(
            "process_start",
            json!({"label": "启动服务", "command": "x".repeat(65_000)}),
        );
        assert_eq!(
            summary(&state, &large_process).as_deref(),
            Some("启动服务"),
            "a large command does not hide the label"
        );

        let mut snap = snapshot("shell");
        snap.intent = Some("  检查日志  ".to_owned());
        snap.command = Some("tail -f app.log".to_owned());
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("检查日志")
        );
        snap.intent = Some(" \n\t ".to_owned());
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("tail -f app.log")
        );
        snap.intent = None;
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("tail -f app.log")
        );

        let mut file = snapshot("read_file");
        file.path = Some("notes.md".to_owned());
        file.intent = Some("ignored".to_owned());
        assert_eq!(
            for_snapshot(&state, &file).summary.as_deref(),
            Some("notes.md")
        );

        let mut process = snapshot("process_start");
        process.intent = Some("  ".to_owned());
        assert_eq!(for_snapshot(&state, &process).summary, None);
        process.intent = Some("启动服务".to_owned());
        process.command = Some("x".repeat(65_000));
        assert_eq!(
            for_snapshot(&state, &process).summary.as_deref(),
            Some("启动服务")
        );
    }

    #[test]
    fn shell_summary_is_the_first_command_line_and_exit_is_a_result_hint() {
        let state = State::default();
        let shell = exited(
            action(
                "shell",
                json!({"command": "\n  printf first  \nsecond line"}),
            ),
            7,
        );
        let charms = for_action(&state, &shell);
        assert_eq!(charms.summary.as_deref(), Some("printf first"));
        assert_eq!(charms.result_hint.as_deref(), Some("exit 7"));

        let ok = exited(action("shell", json!({"command": "true"})), 0);
        assert_eq!(hint(&state, &ok), None);
        let no_code = action("shell", json!({"command": "true"}));
        assert_eq!(hint(&state, &no_code), None);

        let long = action("shell", json!({"command": "x".repeat(200)}));
        let long_summary = summary(&state, &long).unwrap();
        assert_eq!(long_summary.chars().count(), 80);
        assert!(long_summary.ends_with('…'));

        let empty = exited(action("shell", json!({"command": " \n "})), 2);
        assert_eq!(summary(&state, &empty), None);
        assert_eq!(hint(&state, &empty).as_deref(), Some("exit 2"));

        let mut snap = snapshot("shell");
        snap.command = Some("\n echo snapshot \nnext".to_owned());
        snap.exit_code = Some(3);
        let projected = for_snapshot(&state, &snap);
        assert_eq!(projected.summary.as_deref(), Some("echo snapshot"));
        assert_eq!(projected.result_hint.as_deref(), Some("exit 3"));
        snap.intent = Some("检查日志".to_owned());
        let projected = for_snapshot(&state, &snap);
        assert_eq!(projected.summary.as_deref(), Some("检查日志"));
        snap.intent = None;
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("echo snapshot")
        );
        snap.exit_code = Some(0);
        assert_eq!(for_snapshot(&state, &snap).result_hint, None);
    }

    #[test]
    fn file_tools_summarize_their_path_and_transfer_names_both_ends() {
        let state = State::default();
        assert_eq!(
            summary(
                &state,
                &action("read_file", json!({"path": " notes/a.md "}))
            )
            .as_deref(),
            Some("notes/a.md")
        );
        assert_eq!(
            summary(
                &state,
                &action("write_file", json!({"path": "notes.txt", "content": "hé"}))
            ),
            Some("notes.txt".to_owned()),
            "a write summary names the path, not the content length"
        );
        assert_eq!(
            summary(&state, &action("list_files", json!({"path": "."}))).as_deref(),
            Some(".")
        );
        assert_eq!(
            summary(&state, &action("read_file", json!({"path": "  "}))),
            None
        );
        assert_eq!(summary(&state, &action("read_file", json!({}))), None);
        let long_path = format!("dir/{}", "a".repeat(200));
        let long_summary =
            summary(&state, &action("read_file", json!({"path": long_path}))).unwrap();
        assert_eq!(long_summary.chars().count(), 120);
        assert!(long_summary.ends_with('…'));

        let transfer = action(
            "transfer_file",
            json!({"from_path": "/tmp/src/a.bin", "to_path": "C:\\dest\\b.bin"}),
        );
        assert_eq!(summary(&state, &transfer).as_deref(), Some("a.bin → b.bin"));
        assert_eq!(
            summary(
                &state,
                &action("transfer_file", json!({"from_path": "/tmp/only.bin"}))
            )
            .as_deref(),
            Some("only.bin")
        );
        assert_eq!(
            summary(
                &state,
                &action("transfer_file", json!({"from_path": "/", "to_path": "\\"}))
            ),
            None
        );

        let mut snap = snapshot("read_file");
        snap.path = Some("notes/plan.md".to_owned());
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("notes/plan.md")
        );
        snap.path = None;
        assert_eq!(for_snapshot(&state, &snap).summary, None);
        let mut transfer = snapshot("transfer_file");
        transfer.from_path = Some("/tmp/src/a.bin".to_owned());
        transfer.to_path = Some("/tmp/dst/c.bin".to_owned());
        assert_eq!(
            for_snapshot(&state, &transfer).summary.as_deref(),
            Some("a.bin → c.bin")
        );
        transfer.from_path = None;
        transfer.to_path = None;
        assert_eq!(for_snapshot(&state, &transfer).summary, None);
    }

    #[test]
    fn skill_tools_name_their_skill_and_script() {
        let skill_id = Id::new();
        let state = state_with_skill(skill_id, "Deploy");
        let mut script = action(
            "run_skill_script",
            json!({"skill": "ignored-name", "script": "check.sh"}),
        );
        script.skill = Some(skill_id);
        script.script = Some("check.sh".to_owned());
        assert_eq!(
            summary(&state, &script).as_deref(),
            Some("Deploy / check.sh"),
            "a known Skill identity names the Skill"
        );
        assert_eq!(
            summary(
                &State::default(),
                &action(
                    "run_skill_script",
                    json!({"skill": "Manual", "script": "run.sh"})
                )
            )
            .as_deref(),
            Some("Manual / run.sh")
        );
        let mut script_only = action("run_skill_script", json!({}));
        script_only.script = Some("scripts/check.sh".to_owned());
        assert_eq!(
            summary(&State::default(), &script_only).as_deref(),
            Some("scripts/check.sh")
        );
        let mut scripted = action("run_skill_script", json!({"script": "from-args.sh"}));
        scripted.script = Some("from-column.sh".to_owned());
        assert_eq!(
            summary(&State::default(), &scripted).as_deref(),
            Some("from-args.sh"),
            "parsed arguments win when present, recorded fields are fallback"
        );
        assert_eq!(
            summary(&State::default(), &action("run_skill_script", json!({}))),
            None
        );
        assert_eq!(
            summary(
                &State::default(),
                &action("skill", json!({"name": " review "}))
            )
            .as_deref(),
            Some("review")
        );
        assert_eq!(
            summary(
                &State::default(),
                &action("skill", json!({"name": "  ", "reference": "x"}))
            ),
            None
        );

        let mut snap = snapshot("run_skill_script");
        snap.skill_arg = Some("Deploy".to_owned());
        snap.script = Some("check.sh".to_owned());
        assert_eq!(
            for_snapshot(&State::default(), &snap).summary.as_deref(),
            Some("Deploy / check.sh")
        );
        snap.intent = Some("部署脚本".to_owned());
        assert_eq!(
            for_snapshot(&State::default(), &snap).summary.as_deref(),
            Some("部署脚本")
        );
        snap.intent = None;
        snap.skill_arg = None;
        snap.script = Some("scripts/check.sh".to_owned());
        assert_eq!(
            for_snapshot(&State::default(), &snap).summary.as_deref(),
            Some("scripts/check.sh")
        );
        let mut skill = snapshot("skill");
        skill.skill_arg = Some("review".to_owned());
        assert_eq!(
            for_snapshot(&State::default(), &skill).summary.as_deref(),
            Some("review")
        );
        skill.skill_arg = Some("  ".to_owned());
        assert_eq!(for_snapshot(&State::default(), &skill).summary, None);
    }

    #[test]
    fn screen_act_summaries_only_name_action_kinds() {
        let state = State::default();
        let batch = action(
            "screen_act",
            json!({"actions": [
                {"kind": "left_click", "x": 12, "y": 34},
                {"kind": "type", "text": "hello\nworld"},
                {"kind": "key", "keys": "Return"},
                {"kind": "wait", "ms": 500},
            ]}),
        );
        let text = summary(&state, &batch).unwrap();
        assert_eq!(text, "click → type → key → …");
        for leaked in ["12", "34", "hello", "world", "Return", "500"] {
            assert!(!text.contains(leaked), "{leaked} leaked into {text}");
        }

        let mapped = action(
            "screen_act",
            json!({"actions": [
                {"kind": "double_click", "x": 1, "y": 2},
                {"kind": "type_secret", "entry": "vault-entry", "field": "password"},
                {"kind": "left_click_drag", "start_x": 3, "start_y": 4, "end_x": 5, "end_y": 6},
                {"kind": "mystery_kind"},
            ]}),
        );
        let text = summary(&state, &mapped).unwrap();
        assert_eq!(text, "double click → type secret → drag → …");
        for leaked in ["vault-entry", "password", "1", "2", "3", "4"] {
            assert!(!text.contains(leaked), "{leaked} leaked into {text}");
        }

        assert_eq!(
            summary(
                &state,
                &action(
                    "screen_act",
                    json!({"actions": [
                        {"kind": "triple_click"},
                        {"kind": "right_click"},
                        {"kind": "mouse_move"},
                    ]})
                )
            )
            .as_deref(),
            Some("triple click → right click → move")
        );
        assert_eq!(
            summary(
                &state,
                &action(
                    "screen_act",
                    json!({"actions": [
                        {"kind": "left_mouse_down"},
                        {"kind": "left_mouse_up"},
                        {"kind": "scroll"},
                    ]})
                )
            )
            .as_deref(),
            Some("press → release → scroll")
        );
        assert_eq!(
            summary(
                &state,
                &action(
                    "screen_act",
                    json!({"actions": [
                        {"kind": "cursor_position"},
                        {"kind": "wait"},
                        {"kind": "mystery"},
                    ]})
                )
            )
            .as_deref(),
            Some("cursor position → wait → mystery")
        );
        assert_eq!(
            summary(&state, &action("screen_act", json!({"actions": []}))),
            None
        );
        assert_eq!(summary(&state, &action("screen_act", json!({}))), None);
        assert_eq!(
            summary(&state, &action("screen_act", json!({"actions": "x"}))),
            None
        );
        let long_batch = action(
            "screen_act",
            json!({"actions": [
                {"kind": "left_click", "x": 12, "y": 34},
                {"kind": "type", "text": "hello world ".repeat(300)},
                {"kind": "key", "keys": "Return"},
                {"kind": "wait", "ms": 500},
            ]}),
        );
        let long_text_summary = summary(&state, &long_batch).unwrap();
        assert_eq!(long_text_summary, "click → type → key → …");
        assert!(!long_text_summary.contains("hello"));

        let mut snap = snapshot("screen_act");
        assert_eq!(for_snapshot(&state, &snap).summary, None);
        snap.screen_kinds = Some("left_click|type|key|wait".to_owned());
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("click → type → key → …")
        );
        snap.screen_kinds = Some("left_click|type|key".to_owned());
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("click → type → key")
        );
        snap.screen_kinds = Some("left_click|type|key|".to_owned());
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("click → type → key")
        );
        snap.screen_kinds = Some("  |double_click|type_secret|mystery".to_owned());
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("double click → type secret → …")
        );
        snap.screen_kinds = Some("|||".to_owned());
        assert_eq!(for_snapshot(&state, &snap).summary, None);
        snap.screen_kinds = Some("left_click".to_owned());
        snap.intent = Some("点击登录".to_owned());
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("点击登录")
        );
    }

    #[test]
    fn a_browser_action_summary_names_controls_without_text_values() {
        let state = State::default();
        assert_eq!(
            summary(
                &state,
                &action(
                    "browser_navigate",
                    json!({"url": "https://example.com/login"})
                )
            )
            .as_deref(),
            Some("open https://example.com/login")
        );
        assert_eq!(
            summary(
                &state,
                &action("browser_snapshot", json!({"query": "Country"}))
            )
            .as_deref(),
            Some("browser snapshot matching \"Country\"")
        );
        assert_eq!(
            summary(
                &state,
                &action(
                    "browser_act",
                    json!({"actions": [
                        {"kind": "click", "target": "@e1"},
                        {"kind": "fill_secret", "target": "@e2", "entry": "site-login", "text": "do-not-show"},
                        {"kind": "scroll", "direction": "right", "amount": 2},
                        {"kind": "back"},
                    ]})
                )
            )
            .as_deref(),
            Some("Browser: click @e1 → fill secret → scroll right → …")
        );
        assert_eq!(
            summary(&state, &action("browser_act", json!({}))).as_deref(),
            Some("Browser action")
        );

        // A projected list summary keeps the browser meaning without any
        // Vault entry, file path, or typed text.
        let mut navigate = snapshot("browser_navigate");
        navigate.browser_url = Some("https://example.com/login".to_owned());
        assert_eq!(
            for_snapshot(&state, &navigate).summary.as_deref(),
            Some("open https://example.com/login")
        );
        let mut browser_snapshot = snapshot("browser_snapshot");
        browser_snapshot.browser_query = Some("Country".to_owned());
        assert_eq!(
            for_snapshot(&state, &browser_snapshot).summary.as_deref(),
            Some("browser snapshot matching \"Country\"")
        );
        let mut browser_act = snapshot("browser_act");
        browser_act.browser_kinds = Some("click|fill_secret|upload|back".to_owned());
        assert_eq!(
            for_snapshot(&state, &browser_act).summary.as_deref(),
            Some("Browser: click → fill secret → upload → …")
        );
        browser_act.browser_kinds = Some("fill_secret".to_owned());
        assert_eq!(
            for_snapshot(&state, &browser_act).summary.as_deref(),
            Some("Browser: fill secret")
        );
    }

    #[test]
    fn browser_url_summaries_mask_userinfo_and_sensitive_query_values() {
        let state = State::default();
        let url = "https://ada:hunter2@x.test/login?token=top-secret&lang=en&access%5Ftoken=encoded-secret#frag";
        let expected =
            "open https://x.test/login?token=[redacted]&lang=en&access%5Ftoken=[redacted]#frag";
        let navigate_summary = summary(&state, &action("browser_navigate", json!({"url": url})))
            .expect("a navigation summary");
        assert_eq!(navigate_summary, expected);
        for secret in ["ada", "hunter2", "top-secret", "encoded-secret"] {
            assert!(
                !navigate_summary.contains(secret),
                "{secret} leaked: {navigate_summary}"
            );
        }

        let mut navigate = snapshot("browser_navigate");
        navigate.browser_url = Some(url.to_owned());
        assert_eq!(
            for_snapshot(&state, &navigate).summary.as_deref(),
            Some(expected)
        );

        // A password in the userinfo of a URL without a path is still dropped.
        let bare = summary(
            &state,
            &action(
                "browser_navigate",
                json!({"url": "https://u:secret@x.test"}),
            ),
        )
        .expect("a summary");
        assert_eq!(bare, "open https://x.test");

        // `;` is a query separator too, so a credential after it is masked.
        let semicolon = summary(
            &state,
            &action(
                "browser_navigate",
                json!({"url": "https://x.test/?a=1;token=semicolon-secret"}),
            ),
        )
        .expect("a summary");
        assert_eq!(semicolon, "open https://x.test/?a=1;token=[redacted]");
    }

    #[test]
    fn app_summaries_name_kinds_and_targets_without_secret_or_input_text() {
        let state = State::default();
        let batch = action(
            "app_act",
            json!({
                "app": "app-1",
                "actions": [
                    {"kind": "click", "target": "@obs-1:e4"},
                    {"kind": "type_secret", "entry": "vault-entry", "field": "password"},
                    {"kind": "set_value", "target": "@obs-1:e5", "value": "typed-secret"},
                    {"kind": "key", "key": "s"}
                ]
            }),
        );
        let text = summary(&state, &batch).unwrap();
        assert_eq!(text, "click → type secret → set value → …");
        for leaked in [
            "vault-entry",
            "password",
            "typed-secret",
            "@obs-1:e4",
            "@obs-1:e5",
        ] {
            assert!(!text.contains(leaked), "{leaked} leaked into {text}");
        }
        // Without a live handle cache, no raw app/window/observation handle
        // ever reaches a summary.
        for observe in [
            json!({"app": "app-1", "window": "w1"}),
            json!({"window": "w1"}),
            json!({"app": "app-1"}),
            json!({}),
        ] {
            let text = summary(&state, &action("app_observe", observe)).unwrap();
            assert_eq!(text, "Observe app");
            for leaked in ["app-1", "w1", "@obs-"] {
                assert!(!text.contains(leaked), "{leaked} leaked into {text}");
            }
        }
        assert_eq!(
            summary(&state, &action("app_act", json!({"actions": []}))).as_deref(),
            Some("App action")
        );
        assert_eq!(
            summary(&state, &action("app_act", json!({"actions": "x"}))).as_deref(),
            Some("App action")
        );
        assert_eq!(
            summary(&state, &action("app_windows", json!({}))).as_deref(),
            Some("List app windows")
        );
        assert_eq!(
            summary(
                &state,
                &action(
                    "app_act",
                    json!({"actions": [
                        {"kind": "double_click"},
                        {"kind": "type_secret", "entry": "e"},
                        {"kind": "perform_action"}
                    ]})
                )
            )
            .as_deref(),
            Some("double click → type secret → perform action")
        );

        // Legacy tools never show their opaque window or element handles.
        assert_eq!(
            summary(&state, &action("app_snapshot", json!({"window": "w1"}))).as_deref(),
            Some("Observe app")
        );
        for tool in ["app_click", "app_type", "app_set_value", "app_scroll"] {
            let arguments = json!({
                "target": "@snap-1:e1",
                "text": "typed-secret",
                "value": "typed-secret",
                "direction": "down",
                "amount": 2
            });
            assert_eq!(
                summary(&state, &action(tool, arguments)).as_deref(),
                Some("App action"),
                "{tool}"
            );
        }
        // Vault blind fills never name their entry or field in a Run summary.
        assert_eq!(
            summary(
                &state,
                &action(
                    "app_type_secret",
                    json!({"target": "@snap-1:e1", "entry": "vault-entry"})
                )
            ),
            None
        );
    }

    #[test]
    fn app_summaries_resolve_live_targets_and_never_leak_handles() {
        use crate::computer_link::{AccessCapabilities, ComputerLinks};

        let links = ComputerLinks::new();
        let computer = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let (frames, _outgoing) = tokio::sync::mpsc::channel(4);
        let _link = links.connect(computer, frames, AccessCapabilities::SUPPORTED);
        links.record_app_windows(
            computer,
            bot,
            &json!([
                {
                    "app": "app-1",
                    "window_id": "w1",
                    "title": "Inbox — 12 new",
                    "app_name": "Notes",
                    "bundle_id": "com.apple.Notes"
                },
                {
                    "app": "app-2",
                    "id": "w2",
                    "title": "A window title that is far too long to show whole in a summary line",
                    "name": "Terminal"
                }
            ])
            .to_string(),
        );
        links.record_app_observe(
            computer,
            bot,
            "app: app-1 (Notes)  window: w1  snapshot: obs-1\n- @obs-1:e4 AXButton \"Save\"",
        );
        let context = |bot| AppSummaryContext {
            links: &links,
            bot,
            home: Some(computer),
        };
        let live = |tool: &str, arguments: Value| {
            live_charms(
                &State::default(),
                &action(tool, arguments),
                &ProcessLabels::default(),
                Some(&context(bot)),
            )
            .summary
        };

        // The resolved display identity names the real application and window,
        // never the live handles the Computer issued.
        assert_eq!(
            live("app_observe", json!({"app": "app-1", "window": "w1"})).as_deref(),
            Some("Notes · Inbox — 12 new")
        );
        assert_eq!(
            live("app_observe", json!({"app": "app-1"})).as_deref(),
            Some("Notes")
        );
        assert_eq!(
            live("app_observe", json!({"window": "w1"})).as_deref(),
            Some("Notes · Inbox — 12 new")
        );
        assert_eq!(
            live("app_observe", json!({"app": "unknown"})).as_deref(),
            Some("Observe app")
        );
        assert_eq!(
            live(
                "app_observe",
                json!({"app": "app-1", "summary": "查看收件箱"})
            )
            .as_deref(),
            Some("查看收件箱")
        );

        let long = live("app_observe", json!({"window": "w2"})).unwrap();
        assert!(long.starts_with("Terminal · "), "{long}");
        assert!(
            long.chars().count() <= "Terminal · ".chars().count() + 40,
            "the window title stays within 40 characters: {long}"
        );
        assert!(!long.contains("far too long to show whole"), "{long}");

        assert_eq!(
            live(
                "app_act",
                json!({
                    "app": "app-1",
                    "actions": [
                        {"kind": "click", "target": "@obs-1:e4"},
                        {"kind": "type", "text": "do-not-show"}
                    ]
                })
            )
            .as_deref(),
            Some("Notes · click → type")
        );
        // A batch that names no app resolves through its observation target.
        assert_eq!(
            live(
                "app_act",
                json!({"actions": [{"kind": "click", "target": "@obs-1:e4"}]})
            )
            .as_deref(),
            Some("Notes · click")
        );
        assert_eq!(
            live(
                "app_act",
                json!({
                    "actions": [
                        {"kind": "double_click"},
                        {"kind": "type_secret", "entry": "vault-entry"}
                    ]
                })
            )
            .as_deref(),
            Some("double click → type secret")
        );
        assert_eq!(
            live("app_act", json!({"app": "app-1", "actions": []})).as_deref(),
            Some("Notes")
        );
        assert_eq!(
            live("app_windows", json!({})).as_deref(),
            Some("List app windows")
        );

        // The cache is per Bot: another Bot cannot resolve this Bot's handles.
        let other = live_charms(
            &State::default(),
            &action("app_observe", json!({"app": "app-1", "window": "w1"})),
            &ProcessLabels::default(),
            Some(&context(other_bot)),
        );
        assert_eq!(other.summary.as_deref(), Some("Observe app"));
        let other_act = live_charms(
            &State::default(),
            &action(
                "app_act",
                json!({"app": "app-1", "actions": [{"kind": "click"}]}),
            ),
            &ProcessLabels::default(),
            Some(&context(other_bot)),
        );
        assert_eq!(other_act.summary.as_deref(), Some("click"));

        // No resolved summary carries an internal handle or typed text.
        for text in [
            live("app_observe", json!({"app": "app-1", "window": "w1"})),
            live(
                "app_act",
                json!({
                    "app": "app-1",
                    "actions": [
                        {"kind": "click", "target": "@obs-1:e4"},
                        {"kind": "type", "text": "do-not-show"}
                    ]
                }),
            ),
            live("app_observe", json!({"window": "w2"})),
        ]
        .into_iter()
        .flatten()
        {
            for leaked in [
                "app-1",
                "app-2",
                "w1",
                "w2",
                "obs-1",
                "@obs-",
                "do-not-show",
            ] {
                assert!(!text.contains(leaked), "{leaked} leaked into {text}");
            }
        }

        // The projected snapshot path keeps its safe defaults and never falls
        // back to raw handles; a model intent still wins.
        let projected = |tool: &str| {
            snapshot_charms(
                &State::default(),
                &snapshot(tool),
                &ProcessLabels::default(),
                Some(&context(bot)),
            )
            .summary
        };
        assert_eq!(
            projected("app_windows").as_deref(),
            Some("List app windows")
        );
        assert_eq!(projected("app_observe").as_deref(), Some("Observe app"));
        assert_eq!(projected("app_act").as_deref(), Some("App action"));
        for text in [
            projected("app_windows"),
            projected("app_observe"),
            projected("app_act"),
        ]
        .into_iter()
        .flatten()
        {
            for leaked in ["app-1", "app-2", "w1", "obs-1", "@obs-"] {
                assert!(!text.contains(leaked), "{leaked} leaked into {text}");
            }
        }
        let mut observe = snapshot("app_observe");
        observe.intent = Some("查看收件箱".to_owned());
        assert_eq!(
            snapshot_charms(
                &State::default(),
                &observe,
                &ProcessLabels::default(),
                Some(&context(bot))
            )
            .summary
            .as_deref(),
            Some("查看收件箱")
        );
        let mut act = snapshot("app_act");
        act.intent = Some("填写表单".to_owned());
        assert_eq!(
            snapshot_charms(
                &State::default(),
                &act,
                &ProcessLabels::default(),
                Some(&context(bot))
            )
            .summary
            .as_deref(),
            Some("填写表单")
        );
        let mut windows = snapshot("app_windows");
        windows.intent = Some("查找天眼日志窗口".to_owned());
        assert_eq!(
            snapshot_charms(
                &State::default(),
                &windows,
                &ProcessLabels::default(),
                Some(&context(bot))
            )
            .summary
            .as_deref(),
            Some("查找天眼日志窗口")
        );
    }

    #[test]
    fn mcp_summaries_prefer_semantic_arguments_and_fall_back_to_scalar_values() {
        let server = Id::new();
        let state = state_with_mcp(server, "Docs");
        let mcp = |tool: &str, arguments: Value| {
            let mut action = action(tool, arguments);
            action.server = Some(server);
            action
        };
        assert_eq!(
            summary(
                &state,
                &mcp(
                    "search",
                    json!({"query": "needle", "url": "https://example.com"})
                )
            )
            .as_deref(),
            Some("Docs / search · needle")
        );
        assert_eq!(
            summary(
                &state,
                &mcp("search", json!({"q": "qval", "query": "queryval"}))
            )
            .as_deref(),
            Some("Docs / search · queryval")
        );
        assert_eq!(
            summary(
                &state,
                &mcp("search", json!({"keyword": "kval", "q": "qval"}))
            )
            .as_deref(),
            Some("Docs / search · qval")
        );
        assert_eq!(
            summary(
                &state,
                &mcp("search", json!({"path": "/p", "url": "https://x"}))
            )
            .as_deref(),
            Some("Docs / search · https://x")
        );
        assert_eq!(
            summary(
                &state,
                &mcp("search", json!({"title": "Title", "query": " "}))
            )
            .as_deref(),
            Some("Docs / search · Title")
        );
        assert_eq!(
            summary(&state, &mcp("search", json!({"limit": 5, "ok": false}))).as_deref(),
            Some("Docs / search · 5")
        );
        assert_eq!(
            summary(&state, &mcp("search", json!({"ok": true}))).as_deref(),
            Some("Docs / search · true")
        );
        assert_eq!(
            summary(
                &state,
                &mcp("search", json!({"command": {"secret": "raw"}}))
            )
            .as_deref(),
            Some("Docs / search"),
            "an object argument never leaks its JSON into a summary"
        );
        assert_eq!(
            summary(&state, &mcp("search", json!({"query": ""}))).as_deref(),
            Some("Docs / search")
        );

        let unknown = Id::new();
        let mut foreign = action("echo", json!({"query": "hi"}));
        foreign.server = Some(unknown);
        let expected = format!("{unknown} / echo · hi");
        assert_eq!(
            summary(&state, &foreign).as_deref(),
            Some(expected.as_str())
        );

        let mut long = action("search", json!({"query": "q".repeat(300)}));
        long.server = Some(server);
        let long_summary = summary(&state, &long).unwrap();
        assert!(long_summary.chars().count() <= 180);
        assert!(long_summary.starts_with("Docs / search · q"));
        assert!(long_summary.ends_with('…'));
        let long_server = state_with_mcp(Id::new(), &"S".repeat(300));
        let long_server_id = long_server.mcps[0].server;
        let mut named = action("search", json!({"query": "needle"}));
        named.server = Some(long_server_id);
        let named_summary = summary(&long_server, &named).unwrap();
        assert_eq!(named_summary.chars().count(), 180);
        assert!(named_summary.ends_with('…'));

        let mut snap = snapshot("search");
        snap.server = Some(server);
        snap.mcp_arg = Some("needle".to_owned());
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("Docs / search · needle")
        );
        snap.mcp_arg = None;
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("Docs / search")
        );
        // An MCP tool that shares a built-in name never takes exit hints.
        let mut remote_shell = exited(action("shell", json!({"command": "true"})), 4);
        remote_shell.server = Some(server);
        let charms = for_action(&state, &remote_shell);
        assert_eq!(charms.summary.as_deref(), Some("Docs / shell · true"));
        assert_eq!(charms.result_hint, None);
    }

    #[test]
    fn mcp_fallback_skips_sensitive_keys_long_scalars_and_objects() {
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

        assert_eq!(
            mcp_argument(&json!({"api_key": "sk-secret", "password": "pw", "token": "tk"})),
            None,
            "sensitive-only arguments produce no value"
        );
        assert_eq!(
            mcp_argument(&json!({"api_key": "sk-secret", "zebra": "safe"})).as_deref(),
            Some("safe")
        );
        assert_eq!(
            mcp_argument(&json!({
                "authorization": "Bearer x",
                "token": "_t",
                "cookie": "c",
                "private_key": "pk",
                "signature": "sig",
                "zz": "safe",
            }))
            .as_deref(),
            Some("safe")
        );
        assert_eq!(
            mcp_argument(&json!({"key": "k", "my_key": "mk", "my-key": "mk2", "z": "safe"}))
                .as_deref(),
            Some("safe")
        );
        assert_eq!(
            mcp_argument(&json!({"query": "needle", "api_key": "sk-secret"})).as_deref(),
            Some("needle"),
            "the semantic priority keys stay first"
        );
        assert_eq!(
            mcp_argument(&json!({"query": {"nested": 1}, "zebra": "safe"})).as_deref(),
            Some("safe")
        );
        assert_eq!(
            mcp_argument(&json!({"query": "", "q": 7})).as_deref(),
            Some("7")
        );
        assert_eq!(
            mcp_argument(&json!({"query": " \n\t ", "q": "needle"})).as_deref(),
            Some("needle"),
            "ASCII whitespace-only queries are skipped, matching the SQL extraction"
        );
        let longest_safe = "x".repeat(120);
        assert_eq!(
            mcp_argument(&json!({"alpha": longest_safe.clone()})).as_deref(),
            Some(longest_safe.as_str()),
            "a scalar at the short bound is kept"
        );
        assert_eq!(
            mcp_argument(&json!({"alpha": "x".repeat(121), "limit": 5})).as_deref(),
            Some("5"),
            "an overlong scalar is skipped for the next safe scalar"
        );
        assert_eq!(
            mcp_argument(&json!({"alpha": "x".repeat(121)})),
            None,
            "an overlong only scalar is not shown"
        );
        assert_eq!(
            mcp_argument(&json!({"flag": true})).as_deref(),
            Some("true")
        );
        assert_eq!(mcp_argument(&json!([])), None);
        assert_eq!(mcp_argument(&json!("text")), None);
        assert_eq!(
            mcp_argument(&json!({"query": "needle", "blob": "x".repeat(5000)})).as_deref(),
            Some("needle"),
            "a huge sibling argument does not hide the semantic value"
        );
        assert_eq!(
            mcp_argument(&json!({
                "api_key": "sk-secret",
                "blob": "x".repeat(5000),
                "note": "safe",
            }))
            .as_deref(),
            Some("safe"),
            "sensitive and overlong fallbacks are skipped for a safe scalar"
        );

        let server = Id::new();
        let state = state_with_mcp(server, "Docs");
        let mut action = action("search", json!({"api_key": "sk-secret", "token": "tk"}));
        action.server = Some(server);
        assert_eq!(summary(&state, &action).as_deref(), Some("Docs / search"));
        let mut snap = snapshot("search");
        snap.server = Some(server);
        snap.mcp_arg = None;
        assert_eq!(
            for_snapshot(&state, &snap).summary.as_deref(),
            Some("Docs / search")
        );
    }

    #[test]
    fn result_hints_report_shell_exit_and_builtin_counts_only() {
        let state = State::default();
        assert_eq!(
            hint(
                &state,
                &exited(action("shell", json!({"command": "false"})), 1)
            )
            .as_deref(),
            Some("exit 1")
        );
        let list = action("list_files", json!({"path": "."}));
        let mut listed = list.clone();
        listed.output = "a\n\n  b  \n".to_owned();
        assert_eq!(hint(&state, &listed).as_deref(), Some("2 entries"));
        listed.output = "a\n".to_owned();
        assert_eq!(hint(&state, &listed).as_deref(), Some("1 entry"));
        listed.output = String::new();
        assert_eq!(hint(&state, &listed).as_deref(), Some("0 entries"));
        listed.truncated = true;
        assert_eq!(hint(&state, &listed), None);
        listed.truncated = false;
        listed.omitted_bytes = 1;
        assert_eq!(hint(&state, &listed), None);
        let mut failed = list.clone();
        failed.status = ActionStatus::Failed;
        failed.output = "a\nb\n".to_owned();
        assert_eq!(hint(&state, &failed), None);

        for tool in ["list_computers", "space_list_computers"] {
            let mut found = action(tool, json!({}));
            found.output = json!({"computers": [{"id": 1}, {"id": 2}, {"id": 3}]}).to_string();
            assert_eq!(hint(&state, &found).as_deref(), Some("3 computers"));
            found.output = "not json".to_owned();
            assert_eq!(hint(&state, &found), None);
            found.output = json!({"other": []}).to_string();
            assert_eq!(hint(&state, &found), None);
            found.output = json!({"computers": "not an array"}).to_string();
            assert_eq!(hint(&state, &found), None);
            found.output = json!({"computers": [1, 2]}).to_string();
            found.truncated = true;
            assert_eq!(hint(&state, &found), None);
            found.truncated = false;
            found.status = ActionStatus::Failed;
            assert_eq!(hint(&state, &found), None);
        }

        let mut bots = action("space_list_bots", json!({}));
        bots.output = json!({"bots": [{"id": 1}]}).to_string();
        assert_eq!(hint(&state, &bots).as_deref(), Some("1 bot"));
        bots.output = json!({"bots": [{"id": 1}, {"id": 2}]}).to_string();
        assert_eq!(hint(&state, &bots).as_deref(), Some("2 bots"));
        bots.output = json!({"computers": [1]}).to_string();
        assert_eq!(hint(&state, &bots), None);
        bots.output = "".to_owned();
        assert_eq!(hint(&state, &bots), None);

        // Other tools never derive a result cue from free text.
        let mut read = action("read_file", json!({"path": "a"}));
        read.output = json!({"computers": [1]}).to_string();
        assert_eq!(hint(&state, &read), None);
        let mut foreign = action("list_computers", json!({}));
        foreign.server = Some(Id::new());
        foreign.output = json!({"computers": [1]}).to_string();
        assert_eq!(hint(&state, &foreign), None);

        // A snapshot derives the same hints from its exit code and complete
        // output preview.
        let mut snap = snapshot("shell");
        snap.exit_code = Some(2);
        assert_eq!(
            for_snapshot(&state, &snap).result_hint.as_deref(),
            Some("exit 2")
        );
        snap.exit_code = Some(0);
        assert_eq!(for_snapshot(&state, &snap).result_hint, None);

        let mut files = snapshot("list_files");
        files.path = Some(".".to_owned());
        files.listing_output = Some("a\n\n b \n".to_owned());
        assert_eq!(
            for_snapshot(&state, &files).result_hint.as_deref(),
            Some("2 entries")
        );
        files.listing_output = Some("a\n".to_owned());
        assert_eq!(
            for_snapshot(&state, &files).result_hint.as_deref(),
            Some("1 entry")
        );
        files.listing_output = Some(String::new());
        assert_eq!(
            for_snapshot(&state, &files).result_hint.as_deref(),
            Some("0 entries")
        );
        files.listing_output = None;
        assert_eq!(
            for_snapshot(&state, &files).result_hint,
            None,
            "a truncated listing has no complete output"
        );
        files.listing_output = Some("a\n".to_owned());
        files.status = ActionStatus::Failed;
        assert_eq!(for_snapshot(&state, &files).result_hint, None);
        files.status = ActionStatus::Succeeded;

        for tool in ["list_computers", "space_list_computers"] {
            let mut snap = snapshot(tool);
            snap.listing_output = Some(json!({"computers": []}).to_string());
            assert_eq!(
                for_snapshot(&state, &snap).result_hint.as_deref(),
                Some("0 computers")
            );
            snap.listing_output = Some(json!({"computers": [{"id": 1}]}).to_string());
            assert_eq!(
                for_snapshot(&state, &snap).result_hint.as_deref(),
                Some("1 computer")
            );
            snap.listing_output = Some(json!({"computers": [1, 2, 3]}).to_string());
            assert_eq!(
                for_snapshot(&state, &snap).result_hint.as_deref(),
                Some("3 computers")
            );
            snap.listing_output = Some("not json".to_owned());
            assert_eq!(for_snapshot(&state, &snap).result_hint, None);
            snap.listing_output = Some(json!({"computers": "not an array"}).to_string());
            assert_eq!(for_snapshot(&state, &snap).result_hint, None);
            snap.listing_output = Some(json!({"other": []}).to_string());
            assert_eq!(for_snapshot(&state, &snap).result_hint, None);
            snap.listing_output = None;
            assert_eq!(for_snapshot(&state, &snap).result_hint, None);
            snap.listing_output = Some(json!({"computers": [1]}).to_string());
            snap.status = ActionStatus::Failed;
            assert_eq!(for_snapshot(&state, &snap).result_hint, None);
        }

        let mut bots = snapshot("space_list_bots");
        bots.listing_output = Some(json!({"bots": [{"id": 1}]}).to_string());
        assert_eq!(
            for_snapshot(&state, &bots).result_hint.as_deref(),
            Some("1 bot")
        );
        bots.listing_output = Some(json!({"bots": [1, 2]}).to_string());
        assert_eq!(
            for_snapshot(&state, &bots).result_hint.as_deref(),
            Some("2 bots")
        );
        bots.listing_output = Some("not json".to_owned());
        assert_eq!(for_snapshot(&state, &bots).result_hint, None);
        bots.listing_output = Some(json!({"computers": [1]}).to_string());
        assert_eq!(for_snapshot(&state, &bots).result_hint, None);
        bots.listing_output = Some(json!({"bots": [1]}).to_string());
        bots.status = ActionStatus::Failed;
        assert_eq!(for_snapshot(&state, &bots).result_hint, None);

        let mut remote = snapshot("list_files");
        remote.server = Some(Id::new());
        remote.listing_output = Some("a\nb\n".to_owned());
        assert_eq!(for_snapshot(&state, &remote).result_hint, None);

        // A complete listing larger than any preview bound still counts the
        // same way live and projected.
        let large_listing = (0..1500)
            .map(|index| format!("file-{index}.txt"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(large_listing.len() > 4096);
        let mut large_live = action("list_files", json!({"path": "."}));
        large_live.output = large_listing.clone();
        assert_eq!(hint(&state, &large_live).as_deref(), Some("1500 entries"));
        let mut large_snap = snapshot("list_files");
        large_snap.listing_output = Some(large_listing);
        assert_eq!(
            for_snapshot(&state, &large_snap).result_hint.as_deref(),
            Some("1500 entries")
        );
    }

    #[test]
    fn withheld_outputs_never_count_as_listings() {
        let state = State::default();
        for tool in [
            "list_files",
            "list_computers",
            "space_list_computers",
            "space_list_bots",
            "process_list",
        ] {
            for withheld in [VAULT_WITHHELD_SUCCESS, VAULT_WITHHELD_FAILURE] {
                let mut live = action(tool, json!({}));
                live.output = withheld.to_owned();
                assert_eq!(hint(&state, &live), None, "{tool} live: {withheld}");
                let mut snap = snapshot(tool);
                snap.listing_output = Some(withheld.to_owned());
                assert_eq!(
                    for_snapshot(&state, &snap).result_hint,
                    None,
                    "{tool} projected: {withheld}"
                );
            }
        }
        // The shell's exit cue is structural and does not depend on output.
        let mut shell = exited(action("shell", json!({"command": "true"})), 3);
        shell.output = VAULT_WITHHELD_SUCCESS.to_owned();
        assert_eq!(hint(&state, &shell).as_deref(), Some("exit 3"));
    }

    #[test]
    fn tools_without_a_rule_or_with_secret_fields_keep_no_summary() {
        let state = State::default();
        for tool in [
            "list_computers",
            "space_list_computers",
            "space_list_bots",
            "automation_create",
            "screenshot",
            "process_read",
            "handoff_to_bot",
        ] {
            assert_eq!(
                summary(&state, &action(tool, json!({"query": "x", "name": "n"}))),
                None,
                "{tool} has no deterministic summary rule"
            );
        }
        assert_eq!(
            summary(
                &state,
                &action(
                    "app_type_secret",
                    json!({"entry": "vault-entry", "field": "password", "target": "e1"})
                )
            ),
            None,
            "a secret-typing call never names its entry or field"
        );
        let mut secret_snapshot = snapshot("app_type_secret");
        secret_snapshot.intent = Some("ignored".to_owned());
        secret_snapshot.mcp_arg = Some("password".to_owned());
        secret_snapshot.skill_arg = Some("vault-entry".to_owned());
        assert_eq!(for_snapshot(&state, &secret_snapshot).summary, None);
    }

    #[test]
    fn process_followups_use_the_run_start_label_on_live_and_projected_paths() {
        let state = State::default();
        let start = |label: &str, output: &str| {
            let mut action = action(
                "process_start",
                json!({"label": label, "command": "sleep 1"}),
            );
            action.output = output.to_owned();
            action
        };
        let followup = |tool: &str, session: &str| action(tool, json!({"session_id": session}));
        let actions = vec![
            start("运行测试", r#"{"session":"sess-1"}"#),
            followup("process_read", "sess-1"),
            followup("process_write", "sess-1"),
            followup("process_stop", "sess-1"),
        ];
        let labels = ProcessLabels::from_actions(&actions);
        assert_eq!(
            live_charms(&state, &actions[0], &labels, None)
                .summary
                .as_deref(),
            Some("运行测试")
        );
        for action in &actions[1..] {
            assert_eq!(
                live_charms(&state, action, &labels, None)
                    .summary
                    .as_deref(),
                Some("运行测试"),
                "{} uses the process_start label",
                action.tool
            );
        }
        let unknown = followup("process_read", "sess-2");
        assert_eq!(
            live_charms(&state, &unknown, &labels, None).summary,
            None,
            "an unknown session falls back to no summary, never the session id"
        );

        // A session started in another Run never resolves in this Run.
        let other_run = ProcessLabels::from_actions(&[start("其他进程", r#"{"session":"other"}"#)]);
        assert_eq!(
            live_charms(&state, &actions[1], &other_run, None).summary,
            None
        );

        for (label, output, truncated, omitted) in [
            ("  ", r#"{"session":"sess-1"}"#, false, 0),
            ("运行测试", "not json", false, 0),
            ("运行测试", r#"{"session":"sess-1"}"#, true, 0),
            ("运行测试", r#"{"session":"sess-1"}"#, false, 4),
        ] {
            let mut bad = start(label, output);
            bad.truncated = truncated;
            bad.omitted_bytes = omitted;
            let labels = ProcessLabels::from_actions(&[bad]);
            assert_eq!(
                live_charms(&state, &actions[1], &labels, None).summary,
                None,
                "label {label:?}, output {output:?}, truncated {truncated}, omitted {omitted}"
            );
        }
        let mut failed = start("运行测试", r#"{"session":"sess-1"}"#);
        failed.status = ActionStatus::Failed;
        let labels = ProcessLabels::from_actions(&[failed]);
        assert_eq!(
            live_charms(&state, &actions[1], &labels, None).summary,
            None
        );

        // The projection carries the same extracted session and label.
        let mut snap_start = snapshot("process_start");
        snap_start.intent = Some("运行测试".to_owned());
        snap_start.process_session = Some("sess-1".to_owned());
        let mut snap_read = snapshot("process_read");
        snap_read.process_session = Some("sess-1".to_owned());
        let mut snap_write = snapshot("process_write");
        snap_write.process_session = Some("sess-1".to_owned());
        let mut snap_stop = snapshot("process_stop");
        snap_stop.process_session = Some("sess-1".to_owned());
        let snapshots = vec![snap_start, snap_read, snap_write, snap_stop];
        let snap_labels = ProcessLabels::from_snapshots(&snapshots);
        for action in &snapshots[1..] {
            assert_eq!(
                snapshot_charms(&state, action, &snap_labels, None)
                    .summary
                    .as_deref(),
                Some("运行测试"),
                "projected {} uses the start label",
                action.tool
            );
        }
        let mut snap_unknown = snapshot("process_read");
        snap_unknown.process_session = Some("sess-2".to_owned());
        assert_eq!(
            snapshot_charms(&state, &snap_unknown, &snap_labels, None).summary,
            None
        );
        let mut blank_start = snapshot("process_start");
        blank_start.intent = Some("  ".to_owned());
        blank_start.process_session = Some("sess-1".to_owned());
        let blank_labels = ProcessLabels::from_snapshots(&[blank_start]);
        let mut snap_read = snapshot("process_read");
        snap_read.process_session = Some("sess-1".to_owned());
        assert_eq!(
            snapshot_charms(&state, &snap_read, &blank_labels, None).summary,
            None
        );
    }

    #[test]
    fn process_list_hint_counts_complete_sessions_only() {
        let state = State::default();
        let list = |output: &str| {
            let mut action = action("process_list", json!({}));
            action.output = output.to_owned();
            action
        };
        assert_eq!(
            hint(&state, &list(r#"{"sessions":[]}"#)).as_deref(),
            Some("0 sessions")
        );
        assert_eq!(
            hint(&state, &list(r#"{"sessions":[{"session":"a"}]}"#)).as_deref(),
            Some("1 session")
        );
        assert_eq!(
            hint(
                &state,
                &list(r#"{"sessions":[{"session":"a"},{"session":"b"}]}"#)
            )
            .as_deref(),
            Some("2 sessions")
        );
        for output in ["", "not json", r#"{"other":[]}"#, r#"{"sessions":{}}"#] {
            assert_eq!(hint(&state, &list(output)), None, "output {output:?}");
        }
        let mut truncated = list(r#"{"sessions":[{"session":"a"}]}"#);
        truncated.truncated = true;
        assert_eq!(hint(&state, &truncated), None);
        let mut failed = list(r#"{"sessions":[{"session":"a"}]}"#);
        failed.status = ActionStatus::Failed;
        assert_eq!(hint(&state, &failed), None);
        assert_eq!(
            summary(&state, &list(r#"{"sessions":[{"session":"a"}]}"#)),
            None,
            "process_list summary stays empty; the localized hint owns the count"
        );

        let mut snap = snapshot("process_list");
        snap.listing_output = Some(r#"{"sessions":[{"session":"a"},{"session":"b"}]}"#.to_owned());
        let charms = snapshot_charms(&state, &snap, &ProcessLabels::default(), None);
        assert_eq!(charms.summary, None);
        assert_eq!(charms.result_hint.as_deref(), Some("2 sessions"));
        snap.status = ActionStatus::Failed;
        let failed_charms = snapshot_charms(&state, &snap, &ProcessLabels::default(), None);
        assert_eq!(failed_charms.summary, None);
        assert_eq!(failed_charms.result_hint, None);
        snap.status = ActionStatus::Succeeded;
        snap.listing_output = None;
        let empty_charms = snapshot_charms(&state, &snap, &ProcessLabels::default(), None);
        assert_eq!(empty_charms.summary, None);
        assert_eq!(empty_charms.result_hint, None);
    }

    #[test]
    fn visible_tools_cover_external_work_and_hide_internal_mechanisms() {
        let visible = [
            "shell",
            "read_file",
            "write_file",
            "list_files",
            "web_search",
            "web_fetch",
            "screenshot",
            "screen_act",
            "app_windows",
            "app_observe",
            "app_act",
            "app_snapshot",
            "app_click",
            "app_type",
            "app_type_secret",
            "app_set_value",
            "app_scroll",
            "process_start",
            "process_read",
            "process_write",
            "process_stop",
            "process_list",
            "run_skill_script",
            "skill",
            "list_computers",
            "transfer_file",
            "handoff_to_bot",
            "task_create",
            "task_plan",
            "task_list",
            "task_release",
            "task_fail",
            "request_control",
            "automation_create",
            "automation_list",
            "automation_update",
            "automation_pause",
            "automation_delete",
            "automation_run",
            "space_list_computers",
            "space_list_bots",
            "space_list_groups",
            "space_list_capabilities",
            "space_create_bot",
            "space_update_bot",
            "space_delete_bot",
            "space_create_group",
            "space_add_group_member",
            "space_remove_group_member",
            "space_set_group_grant",
            "space_revoke_group_grant",
            "space_subscribe_group_bot",
            "space_create_board",
            "space_update_board",
            "space_delete_board",
            "space_route_to_board",
            "space_list_boards",
            "space_read_board",
            "space_update_group",
            "space_read_context",
            "space_info",
            "space_add_computer",
            "space_add_ssh_computer",
            "space_grant_computer",
            "space_ungrant_computer",
            "space_move_bot",
        ];
        for tool in visible {
            assert!(
                visible_tool(tool, None),
                "{tool} is part of the visible process view"
            );
        }
        assert!(visible_tool("anything", Some(Id::new())));
        assert!(visible_tool("shell", Some(Id::new())));

        let hidden = [
            "remember",
            "forget",
            "list_memories",
            "search_history",
            "read_history",
            "group_read",
            "group_search",
            "library_search",
            "canvas_read",
            "canvas_edit",
            "plan",
            "ask_user",
            "request_credential",
            "list_credentials",
            "delete_credential",
            "load_tools",
            "subagent_spawn",
            "subagent_list",
            "subagent_send",
            "subagent_stop",
            "mcp__docs__search",
            "",
        ];
        for tool in hidden {
            assert!(
                !visible_tool(tool, None),
                "{tool} is an internal mechanism, not a visible action"
            );
        }
    }

    #[test]
    fn clipping_and_one_line_keep_characters_whole() {
        let text = "é".repeat(500);
        let folded = clipped(&text, 120);
        assert_eq!(folded.chars().count(), 120, "{folded}");
        assert!(folded.ends_with('…'), "{folded}");
        assert_eq!(clipped("short", 12), "short");
        assert_eq!(clipped("0123456789", 10), "0123456789");
        assert_eq!(clipped("0123456789a", 10), "012345678…");
        assert_eq!(clipped("abc", 1), "…");
        assert_eq!(one_line("a\nb\u{1b}c"), "a b c");
    }

    #[test]
    fn clipping_keeps_a_summary_at_the_maximum_whole() {
        let exact = "a".repeat(80);
        assert_eq!(clipped(&exact, 80), exact);
        let longer = "a".repeat(81);
        let clipped_longer = clipped(&longer, 80);
        assert_eq!(clipped_longer.chars().count(), 80);
        assert_eq!(clipped_longer, format!("{}…", "a".repeat(79)));
    }
}
