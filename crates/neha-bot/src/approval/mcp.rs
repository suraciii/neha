//! MCP tool read-only classification and legacy Computer MCP card derivation.

use neha_record::state::ApprovalView;

use crate::error::BotError;

use super::DerivedRule;

/// The server-scoped rule a legacy Computer MCP card makes.
///
/// Before Computer MCP cards carried their synthetic server id, their summary
/// was `computer:<server>: <tool>` and `server` was absent. Falling through
/// to the built-in derivation would write a serverless Allow for a same-named
/// built-in tool (for example `app_act` or `browser_act`), so such a card
/// either resolves its exact synthetic server here or fails safely without
/// writing a rule.
pub(super) fn legacy_computer_mcp_derived(
    view: &ApprovalView,
) -> Result<Option<DerivedRule>, BotError> {
    if !neha_record::state::approvals::is_legacy_computer_mcp_card(view) {
        return Ok(None);
    }
    let Some(server) = neha_record::state::approvals::legacy_computer_mcp_server(view) else {
        return Err(BotError::invalid_argument(
            "this approval was recorded before Computer MCP rules named their server; allow it once and try again",
        ));
    };
    Ok(Some(DerivedRule {
        tool: view.tool.clone(),
        command_prefix: None,
        path_prefix: None,
        server: Some(neha::computer::computer_mcp_server_id(
            view.computer,
            server,
        )),
        skill: None,
        script: None,
    }))
}

/// The verbs that name an action changing something outside the reader.
const WRITE_VERBS: [&str; 94] = [
    "accept",
    "add",
    "append",
    "apply",
    "approve",
    "archive",
    "assign",
    "buy",
    "cancel",
    "charge",
    "checkout",
    "clear",
    "close",
    "comment",
    "commit",
    "compose",
    "copy",
    "create",
    "delete",
    "deploy",
    "disable",
    "disconnect",
    "dismiss",
    "draft",
    "drop",
    "edit",
    "enable",
    "exec",
    "execute",
    "export",
    "flag",
    "forward",
    "grant",
    "import",
    "insert",
    "install",
    "invite",
    "invoke",
    "kill",
    "label",
    "launch",
    "link",
    "mark",
    "merge",
    "modify",
    "move",
    "mutate",
    "open",
    "patch",
    "pay",
    "post",
    "publish",
    "purchase",
    "purge",
    "push",
    "put",
    "register",
    "reject",
    "remove",
    "rename",
    "replace",
    "reply",
    "reset",
    "restore",
    "revoke",
    "run",
    "save",
    "schedule",
    "send",
    "set",
    "share",
    "spam",
    "star",
    "start",
    "stop",
    "submit",
    "subscribe",
    "sync",
    "transfer",
    "trash",
    "trigger",
    "unassign",
    "undo",
    "unflag",
    "uninstall",
    "unlabel",
    "unlink",
    "unstar",
    "unsubscribe",
    "untrash",
    "update",
    "upload",
    "upsert",
    "write",
];

/// The verbs that name an action reading without changing anything.
const READ_VERBS: [&str; 23] = [
    "check", "count", "describe", "diff", "explain", "fetch", "find", "get", "inspect", "list",
    "lookup", "preview", "query", "read", "resolve", "search", "show", "stat", "status", "summary",
    "validate", "verify", "view",
];

/// The write verbs that are also ordinary objects of a read.
///
/// `get_draft`, `list_labels`, and `get_commit` read; `draft_reply`,
/// `label_message`, and `commit_changes` write. Only a name whose first verb
/// is a read and whose remaining write verbs are these objects is read.
const READ_OBJECT_VERBS: [&str; 13] = [
    "commit", "commits", "draft", "drafts", "flag", "flags", "label", "labels", "spam", "star",
    "stars", "trash", "trashed",
];

/// Returns whether a server's tool reads without changing anything.
///
/// The declaration is the server's promise, so it is read on both sides: a
/// destructive or explicitly non-read-only tool is a write whatever its name
/// says, and a write verb in the name is a write whatever the server claims.
/// Only after both vetoes does `readOnlyHint: true` or a read verb make the
/// tool read-only; an unknown name is a write, the cautious reading.
pub fn mcp_tool_is_read_only(
    tool_name: &str,
    read_only_hint: Option<bool>,
    destructive_hint: bool,
) -> bool {
    if destructive_hint || read_only_hint == Some(false) {
        return false;
    }
    let tokens = tool_name_tokens(tool_name);
    // A composite name joins two actions, and a prefix cannot judge the
    // second: `get_or_create` reads and writes.
    let composite = tokens.iter().enumerate().any(|(index, token)| {
        matches!(token.as_str(), "and" | "or" | "then") && index > 0 && index + 1 < tokens.len()
    });
    if composite {
        return false;
    }
    // A read verb may take an object whose name is also a write verb.
    if let Some(first) = tokens.first()
        && READ_VERBS.contains(&first.as_str())
        && tokens[1..]
            .iter()
            .filter(|token| WRITE_VERBS.contains(&token.as_str()))
            .all(|token| READ_OBJECT_VERBS.contains(&token.as_str()))
    {
        return true;
    }
    if tokens
        .iter()
        .any(|token| WRITE_VERBS.contains(&token.as_str()))
    {
        return false;
    }
    if read_only_hint == Some(true) {
        return true;
    }
    tokens
        .iter()
        .any(|token| READ_VERBS.contains(&token.as_str()))
}

/// Splits a tool name into lowercase words.
///
/// `_`, `-`, `.`, `:`, `/`, and whitespace separate words, and a camelCase
/// boundary separates them too: `getIssueDetails` is `get`, `issue`, and
/// `details`, while an acronym keeps its own word (`API-post-page`).
fn tool_name_tokens(name: &str) -> Vec<String> {
    let characters: Vec<char> = name.chars().collect();
    let mut tokens = Vec::new();
    let mut current = String::new();
    for (index, character) in characters.iter().copied().enumerate() {
        if !character.is_ascii_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        let boundary = character.is_ascii_uppercase()
            && !current.is_empty()
            && characters.get(index - 1).is_some_and(|previous| {
                previous.is_ascii_lowercase()
                    || previous.is_ascii_digit()
                    || (previous.is_ascii_uppercase()
                        && characters
                            .get(index + 1)
                            .is_some_and(|next| next.is_ascii_lowercase()))
            });
        if boundary {
            tokens.push(std::mem::take(&mut current));
        }
        current.push(character.to_ascii_lowercase());
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}
