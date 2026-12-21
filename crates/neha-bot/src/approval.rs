//! Approval rules, path scopes, and consent derivation.
//!
//! This module owns how lasting Rules match and decide actions, how action
//! paths become rule and grant scopes, and how a first screen consent covers
//! the screen family. Command handlers record the resulting events without
//! keeping a second copy of those rules.

use neha::folder::{PathStyle, has_safe_components, lexical_for, parent_for, path_is_within};

pub use neha::folder::action_path_for;
use neha_record::approval_text::recorded_cwd_for;
pub use neha_record::approval_text::{resolve_action_path_for, sanitize_text};

use neha::id::Id;
use neha::record::{ApprovalScope, Caution, RuleEffect};
use neha_loop::tools::SCREEN_NAMES;
use neha_loop::{Decision, RecordedCall as LoopCall};
use serde_json::Value;

use crate::error::BotError;
use neha_record::state::{ApprovalView, RuleView, State};

/// Returns the rules a lasting answer to a first screen use records.
///
/// The answer covers the whole screen family, and a rule another answer
/// already wrote for the same `(Bot, acting User, tool)` is reused rather than
/// duplicated: two first-use cards both answered Always allow must leave one
/// consent per tool, or removing one answer's rules would leave the other
/// answer's duplicate covering the family. The second half of each entry is
/// the tool only for a rule the answer creates.
pub fn screen_answer_rules(
    state: &State,
    bot: Id,
    acting: Id,
    app_computer: Option<Id>,
) -> Vec<(Id, Option<&'static str>)> {
    let family: &[&str] = if app_computer.is_some() {
        &neha_loop::tools::APP_NAMES
    } else {
        &SCREEN_NAMES
    };
    family
        .iter()
        .map(|tool| {
            let active = state.rules.iter().find(|rule| {
                rule.bot == bot
                    && rule.user == acting
                    && rule.effect == RuleEffect::Allow
                    && (if let Some(id) = app_computer {
                        rule.app_computer == Some(id)
                    } else {
                        rule.screen
                    })
                    && rule.tool == *tool
            });
            match active {
                Some(rule) => (rule.rule, None),
                None => (Id::new(), Some(*tool)),
            }
        })
        .collect()
}

/// Returns whether an Allow rule covers an Ask on one target.
///
/// The rule's tool must match, and its prefix must cover the ask's prefix of
/// the same kind. A tool-only ask rule is covered only by a tool-only allow
/// rule, and an allow rule with a prefix never covers it. Every Allow shell
/// prefix matches at a command-word boundary and only against a safe command
/// form, so a longer Ask must start at a word boundary and be a safe form to
/// be covered. A Local or Hosted equal-prefix Ask is replaced by the Always
/// allow answer it raised, as before; on SSH an equal-prefix Ask still covers
/// longer command words (`github` for `git`) and stays. An Ask carrying a
/// compound or otherwise unsafe form is never covered.
pub fn rule_covers_for_target(
    derived: &DerivedRule,
    ask: &RuleView,
    style: PathStyle,
    ssh: bool,
) -> bool {
    if ask.tool != derived.tool {
        return false;
    }
    // A server's tool rule covers only the Ask rule for that same server and
    // tool. An Ask rule that names no server is wider, so it stays.
    if let Some(server) = derived.server {
        return ask.server == Some(server)
            && ask.command_prefix.is_none()
            && ask.path_prefix.is_none()
            && ask.skill.is_none()
            && ask.script.is_none();
    }
    if ask.server.is_some() {
        return false;
    }
    // A script rule covers only the Ask for that same skill and script.
    if derived.skill.is_some() || derived.script.is_some() {
        return ask.skill == derived.skill && ask.script == derived.script;
    }
    if ask.skill.is_some() || ask.script.is_some() {
        return false;
    }
    match (
        derived.command_prefix.as_deref(),
        derived.path_prefix.as_deref(),
    ) {
        // An Ask is a textual prefix, so an equal Allow prefix does not cover
        // it (`git` also asks for `github`). A strictly longer Ask that starts
        // at a word boundary is covered (`git status` only names commands the
        // boundary-scoped Allow `git` already matches).
        (Some(prefix), _) => ask.command_prefix.as_deref().is_some_and(|ask| {
            if ask == prefix {
                return !ssh;
            }
            command_prefix_matches(ask, prefix) && allow_shell_first_stage(ask, style).is_some()
        }),
        (None, Some(prefix)) => ask
            .path_prefix
            .as_deref()
            .is_some_and(|ask| path_covers_for(prefix, ask, style)),
        (None, None) => ask.command_prefix.is_none() && ask.path_prefix.is_none(),
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn rule_covers(derived: &DerivedRule, ask: &RuleView) -> bool {
    rule_covers_for_target(derived, ask, PathStyle::Posix, false)
}

/// The lasting rule an "Always allow" makes from the action it answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivedRule {
    pub tool: String,
    pub command_prefix: Option<String>,
    pub path_prefix: Option<String>,
    pub server: Option<Id>,
    pub skill: Option<Id>,
    pub script: Option<String>,
}

/// The server-scoped rule a legacy Computer MCP card makes.
///
/// Before Computer MCP cards carried their synthetic server id, their summary
/// was `computer:<server>: <tool>` and `server` was absent. Falling through
/// to the built-in derivation would write a serverless Allow for a same-named
/// built-in tool (for example `app_act` or `browser_act`), so such a card
/// either resolves its exact synthetic server here or fails safely without
/// writing a rule.
fn legacy_computer_mcp_derived(view: &ApprovalView) -> Result<Option<DerivedRule>, BotError> {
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

/// Derives the lasting rule an "Always allow" makes from the action.
pub fn derived_rule(
    view: &ApprovalView,
    cwd: Option<&str>,
    style: PathStyle,
) -> Result<DerivedRule, BotError> {
    let tool = view.tool.clone();
    // A card made for a server's tool names that server and the tool's
    // original name, so the rule that Always allow writes is exact.
    if let Some(server) = view.server {
        return Ok(DerivedRule {
            tool,
            command_prefix: None,
            path_prefix: None,
            server: Some(server),
            skill: None,
            script: None,
        });
    }
    if let Some(legacy) = legacy_computer_mcp_derived(view)? {
        return Ok(legacy);
    }
    let plain = |command_prefix, path_prefix| DerivedRule {
        tool: tool.clone(),
        command_prefix,
        path_prefix,
        server: None,
        skill: None,
        script: None,
    };
    match view.tool.as_str() {
        neha_loop::tools::RUN_SKILL_SCRIPT => {
            let (Some(skill), Some(script)) = (view.skill, view.script.as_deref()) else {
                return Err(BotError::invalid_argument(
                    "the action names no skill and script to make a rule from",
                ));
            };
            Ok(DerivedRule {
                tool,
                command_prefix: None,
                path_prefix: None,
                server: None,
                skill: Some(skill),
                script: Some(script.to_owned()),
            })
        }
        neha_loop::tools::SHELL | neha_loop::tools::PROCESS_START => {
            let command = view
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let prefix = lasting_shell_prefix(command, style).ok_or_else(|| {
                BotError::invalid_argument("the action has no command to make a rule from")
            })?;

            // A managed start is the same command under the same fence, so its
            // lasting answer is a shell rule: one consent covers both tools.
            Ok(DerivedRule {
                tool: neha_loop::tools::SHELL.to_owned(),
                command_prefix: Some(prefix),
                path_prefix: None,
                server: None,
                skill: None,
                script: None,
            })
        }
        neha_loop::tools::READ_FILE
        | neha_loop::tools::WRITE_FILE
        | neha_loop::tools::LIST_FILES => {
            if view
                .arguments
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .is_none()
            {
                return Err(BotError::invalid_argument(
                    "the action has no path to make a rule from",
                ));
            }
            // The card and the rule share one computation, so the scope shown
            // is exactly the scope recorded.
            let scope = lasting_rule_path_at_for(&view.arguments, cwd, style).ok_or_else(|| {
                // A frightening path may be answered once, but it cannot
                // become a lasting scope: its parent is not meaningful.
                BotError::invalid_argument("the action path cannot make a lasting rule")
            })?;

            Ok(plain(None, Some(scope)))
        }
        _ => Ok(plain(None, None)),
    }
}

/// Rebuilds the rule a card already scoped, without resolving its raw path
/// again. The recorded scope and path style are the authority after a restart.
pub fn recorded_derived_rule(
    view: &ApprovalView,
    style: PathStyle,
) -> Result<DerivedRule, BotError> {
    use neha::record::ApprovalScope;
    if let Some(server) = view.server {
        return Ok(DerivedRule {
            tool: view.tool.clone(),
            command_prefix: None,
            path_prefix: None,
            server: Some(server),
            skill: None,
            script: None,
        });
    }
    if let Some(legacy) = legacy_computer_mcp_derived(view)? {
        return Ok(legacy);
    }
    if matches!(
        view.tool.as_str(),
        neha_loop::tools::SHELL | neha_loop::tools::PROCESS_START
    ) {
        return match view.lasting_scope.as_ref() {
            Some(ApprovalScope::Shell { prefix }) => Ok(DerivedRule {
                tool: neha_loop::tools::SHELL.to_owned(),
                command_prefix: Some(prefix.clone()),
                path_prefix: None,
                server: None,
                skill: None,
                script: None,
            }),
            _ => Err(BotError::invalid_argument(
                "this approval cannot make a lasting rule",
            )),
        };
    }
    if matches!(
        view.tool.as_str(),
        neha_loop::tools::READ_FILE | neha_loop::tools::WRITE_FILE | neha_loop::tools::LIST_FILES
    ) {
        let path = match view.lasting_scope.as_ref() {
            Some(ApprovalScope::Root {}) => ".".to_owned(),
            Some(ApprovalScope::Files { path }) => path.clone(),
            _ => {
                return Err(BotError::invalid_argument(
                    "the approval records no path scope to make a rule from",
                ));
            }
        };
        return Ok(DerivedRule {
            tool: view.tool.clone(),
            command_prefix: None,
            path_prefix: Some(path),
            server: None,
            skill: None,
            script: None,
        });
    }

    derived_rule(view, None, style)
}

/// How specific a rule is: a prefix makes it narrower, a longer prefix
/// narrower still, and a skill's script the narrowest of all.
pub fn rule_specificity(rule: &RuleView) -> (u8, usize) {
    if rule.server.is_some() {
        return (3, 0);
    }
    if rule.skill.is_some() || rule.script.is_some() {
        return (2, rule.script.as_deref().map_or(0, str::len));
    }
    match (&rule.command_prefix, &rule.path_prefix) {
        (Some(prefix), _) | (_, Some(prefix)) => (1, prefix.chars().count()),
        (None, None) => (0, 0),
    }
}

/// Returns the rule that decides one action.
///
/// The more specific of a matching ask rule and a matching allow rule wins; a
/// tie stays an ask, the cautious reading of W15. Only an ask rule makes the
/// action wait. `None` means no rule matches.
pub fn decisive_rule(rules: &[RuleView]) -> Option<Decision> {
    let ask = rules
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Ask)
        .max_by_key(|rule| rule_specificity(rule));
    let allow = rules
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Allow)
        .max_by_key(|rule| rule_specificity(rule));
    match (ask, allow) {
        (Some(ask), Some(allow)) => {
            if rule_specificity(allow) > rule_specificity(ask) {
                Some(Decision::Allow)
            } else {
                Some(Decision::Wait)
            }
        }
        (Some(_), None) => Some(Decision::Wait),
        (None, Some(_)) => Some(Decision::Allow),
        (None, None) => None,
    }
}

/// Returns the rule a User must answer for when an action's form defeats
/// prefix matching.
///
/// A shell command with grouping, a pipe, a redirection, a substitution, or a
/// second command cannot be judged by a prefix: an ask rule must not be
/// bypassed with `echo hi; rm x`. A file path with a `..` component or one
/// whose absolute/relative form differs from a rule's prefix is the same.
///
/// Only an ask rule can be bypassed. An Allow rule states that the action runs,
/// so an action whose form a prefix cannot judge still runs when no ask rule is
/// there to be defeated: an Allow rule never makes the Space stricter than no
/// rule at all.
pub fn ambiguous_rule_at(
    call: &LoopCall,
    rules: &[RuleView],
    cwd: Option<&str>,
    style: PathStyle,
) -> bool {
    let ask_rules: Vec<&RuleView> = rules
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Ask)
        .collect();
    if ask_rules.is_empty() {
        return false;
    }
    match call.tool.as_str() {
        neha_loop::tools::SHELL | neha_loop::tools::PROCESS_START => call
            .arguments
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(ambiguous_shell),
        neha_loop::tools::READ_FILE
        | neha_loop::tools::WRITE_FILE
        | neha_loop::tools::LIST_FILES => call
            .arguments
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|path| ambiguous_path_at_for(path, &ask_rules, cwd, style)),
        _ => false,
    }
}

/// Returns whether a shell command uses a form a prefix cannot judge.
fn ambiguous_shell(command: &str) -> bool {
    command.chars().any(|ch| {
        matches!(
            ch,
            ';' | '|' | '&' | '\n' | '\r' | '`' | '$' | '>' | '<' | '(' | ')'
        )
    })
}

/// Returns whether an SSH-guarded shell call uses a form no prefix can judge.
///
/// The SSH guard makes every execution and write ask by itself, so no Ask rule
/// is needed for the form to matter: a lasting Allow rule for one command
/// (`ls`) must never cover a compound command (`ls; rm -rf /`) on a host with
/// no sandbox. Matching still reads the command's first word; this answer is
/// the guard authority that decides whether the form itself is judgeable.
#[must_use]
pub fn ambiguous_ssh_shell(call: &LoopCall) -> bool {
    call.tool == neha_loop::tools::SHELL
        && call
            .arguments
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|command| {
                // POSIX separates command words with space and tab only. A
                // non-ASCII whitespace (including leading NBSP) is part of the
                // command word to the shell, so a prefix cannot judge it.
                let unusual_whitespace = command
                    .chars()
                    .any(|ch| ch.is_whitespace() && ch != ' ' && ch != '\t');
                unusual_whitespace || ambiguous_shell(command)
            })
}

/// Returns whether a path is ambiguous for the rules that exist.
#[cfg(any(test, feature = "test-support"))]
pub fn ambiguous_path(path: &str, rules: &[RuleView]) -> bool {
    let asks: Vec<&RuleView> = rules
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Ask)
        .collect();
    ambiguous_path_at_for(path, &asks, None, PathStyle::Posix)
}

pub fn ambiguous_path_at_for(
    path: &str,
    rules: &[&RuleView],
    cwd: Option<&str>,
    style: PathStyle,
) -> bool {
    let Some(path) = resolve_action_path_for(path, cwd, style) else {
        return true;
    };
    if has_ambiguous_component(&path, style) {
        return true;
    }
    if style == PathStyle::Windows
        && (!path.is_ascii()
            || rules.iter().any(|rule| {
                rule.path_prefix
                    .as_deref()
                    .is_some_and(|prefix| !prefix.is_ascii())
            }))
    {
        // NTFS compares more than ASCII case. This crate does not reproduce
        // Unicode filesystem folding, so a rule cannot safely decide it.
        return true;
    }
    let absolute = style.is_absolute(&path);

    rules.iter().any(|rule| {
        rule.path_prefix
            .as_deref()
            .is_some_and(|prefix| style.is_absolute(&lexical_for(prefix, style)) != absolute)
    })
}

fn has_ambiguous_component(path: &str, style: PathStyle) -> bool {
    !has_safe_components(path, style)
        || path
            .split(style.separator())
            .any(|component| !component.is_empty() && component.trim().is_empty())
}

#[cfg(any(test, feature = "test-support"))]
pub fn ambiguous_path_at(path: &str, rules: &[RuleView], cwd: Option<&str>) -> bool {
    let asks: Vec<&RuleView> = rules
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Ask)
        .collect();
    ambiguous_path_at_for(path, &asks, cwd, PathStyle::Posix)
}

/// What an "Always allow" would cover, as the tests read it.
#[cfg(any(test, feature = "test-support"))]
pub fn lasting_scope(call: &LoopCall) -> Option<ApprovalScope> {
    lasting_scope_at(call, None, PathStyle::Posix)
}

pub fn lasting_scope_at(
    call: &LoopCall,
    cwd: Option<&str>,
    style: PathStyle,
) -> Option<ApprovalScope> {
    match call.tool.as_str() {
        neha_loop::tools::RUN_SKILL_SCRIPT => {
            let (skill, script) = script_fields(call);
            Some(ApprovalScope::Script {
                skill: skill?.to_owned(),
                script: script?.to_owned(),
            })
        }
        neha_loop::tools::SHELL | neha_loop::tools::PROCESS_START => {
            let command = call
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(ApprovalScope::Shell {
                prefix: lasting_shell_prefix(command, style)?,
            })
        }
        neha_loop::tools::READ_FILE
        | neha_loop::tools::WRITE_FILE
        | neha_loop::tools::LIST_FILES => {
            let scope = lasting_rule_path_at_for(&call.arguments, cwd, style)?;
            if scope == "." {
                Some(ApprovalScope::Root {})
            } else {
                Some(ApprovalScope::Files { path: scope })
            }
        }
        _ => Some(ApprovalScope::Tool {
            tool: call.tool.clone(),
        }),
    }
}

/// Returns the reader-safe copy of a scope while the recorded scope stays raw.
pub fn display_scope(scope: &ApprovalScope) -> ApprovalScope {
    match scope {
        ApprovalScope::Files { path } => ApprovalScope::Files {
            path: sanitize_text(path),
        },
        ApprovalScope::Shell { prefix } => ApprovalScope::Shell {
            prefix: sanitize_text(prefix),
        },
        ApprovalScope::Script { skill, script } => ApprovalScope::Script {
            skill: sanitize_text(skill),
            script: sanitize_text(script),
        },
        ApprovalScope::Grant { folder } => ApprovalScope::Grant {
            folder: sanitize_text(folder),
        },
        ApprovalScope::ReadGrant { folder } => ApprovalScope::ReadGrant {
            folder: sanitize_text(folder),
        },
        other => other.clone(),
    }
}

/// The commands one read-only shell segment may start with.
///
/// The list is deliberately small: a command that can change the machine, run
/// another program, or write a file never appears here. `find`, `fd`, `rg`,
/// `git`, `env`, `date`, `hostname`, `tree`, `df`, `free`, and `command`
/// carry extra argument checks below because some of their flags execute a
/// command, write a file, or do more than observe. The `neha` CLI is handled
/// apart because only named read-only subcommands are allowed, never the
/// program itself.
const READ_ONLY_COMMANDS: [&str; 37] = [
    "pwd", "ls", "dir", "cat", "head", "tail", "wc", "sort", "stat", "file", "which", "where",
    "type", "uname", "whoami", "hostname", "date", "env", "printenv", "echo", "printf", "rg",
    "grep", "fd", "tree", "find", "git", "uptime", "nproc", "free", "df", "du", "id", "lscpu",
    "lsblk", "command", "true",
];

/// The long options a read-only segment may carry.
///
/// Long options are matched by their exact name (before any `=value`): a
/// denylist cannot cover every attached or abbreviated spelling, so an option
/// this list does not name makes the segment a mutation. A spelled-out safe
/// abbreviation is rejected too; the classifier fails closed.
const READ_ONLY_LONG_OPTIONS: &[&str] = &[
    "all",
    "after-context",
    "before-context",
    "binary",
    "cached",
    "charset",
    "classify",
    "color",
    "colour",
    "context",
    "count",
    "decorate",
    "dereference",
    "diff-filter",
    "directory",
    "extended-regexp",
    "files",
    "filelimit",
    "find-renames",
    "first-parent",
    "fixed-strings",
    "follow",
    "format",
    "glob",
    "graph",
    "grep",
    "head",
    "heading",
    "hidden",
    "human-readable",
    "ignore-case",
    "ignore-matching-lines",
    "invert-match",
    "json",
    "line-number",
    "list",
    "literal",
    "long",
    "max-count",
    "max-depth",
    "merge-base",
    "merges",
    "name-only",
    "name-status",
    "no-colour",
    "no-color",
    "no-heading",
    "no-ignore",
    "no-index",
    "no-merges",
    "no-pager",
    "no-patch",
    "noreport",
    "numstat",
    "numeric-uid-gid",
    "only-matching",
    "oneline",
    "patch",
    "perl-regexp",
    "pretty",
    "prune",
    "quiet",
    "recursive",
    "relative",
    "reverse",
    "silent",
    "since",
    "sort",
    "staged",
    "stat",
    "text",
    "time-style",
    "type",
    "unified",
    "until",
    "verbose",
    "version",
    "word-regexp",
];

/// Returns whether one long option names an option this classifier trusts.
///
/// `--color=always` names `color`; `--out=f` names `out` and is refused.
fn long_option_is_read_only(argument: &str) -> bool {
    let Some(name) = argument.strip_prefix("--") else {
        return true;
    };
    let name = name.split('=').next().unwrap_or(name);
    READ_ONLY_LONG_OPTIONS.contains(&name)
}

/// Returns whether one shell command is a conservative read-only pipeline.
///
/// This is the single authority the approval planner and the Caution badge
/// share. It fails closed: a form it cannot prove read-only counts as a
/// mutation. A command must be one or more segments separated by `;`, `&&`,
/// `||`, or `|`, with no redirection beyond POSIX-safe `2>/dev/null` and
/// `2>&1`, no command substitution or subshell beyond `find`'s escaped
/// grouping, no backgrounding or unbalanced quote, and every segment's first
/// word must be an allowlisted read-only command. Every line of a multi-line
/// command must pass on its own, a leading `cd <dir> &&` may set the directory
/// for a read-only remainder, a quoted literal may carry parentheses, and only
/// the named read-only `neha` subcommands are allowed.
#[must_use]
pub fn is_read_only_shell_command(command: &str) -> bool {
    is_read_only_shell_command_for(command, PathStyle::Posix)
}

/// Returns whether one shell command is a conservative read-only pipeline for
/// a target with the given path style.
///
/// Windows shells differ from POSIX shells in ways an ASCII reader cannot see:
/// PowerShell treats an unquoted comma as an array separator and an unquoted
/// `@` as splatting, while `cmd.exe` does not treat an ASCII single quote as
/// quoting at all. The classifier fails closed on those forms: unquoted `,`
/// and `@` are refused everywhere, and on Windows any single quote is refused
/// because PowerShell read-only commands need no quoting that `cmd.exe` would
/// misread, while a POSIX shell's single-quoted literal remains allowed.
#[must_use]
pub fn is_read_only_shell_command_for(command: &str, style: PathStyle) -> bool {
    if style == PathStyle::Windows && command.contains('\'') {
        return false;
    }
    // These characters change how a shell reads the same text, or escape out
    // of the whitelist's view of it. Check the untrimmed text so a non-ASCII
    // space at an edge is refused rather than trimmed away.
    if has_ambiguous_shell_character(command) {
        return false;
    }
    let command = command.trim();
    if command.is_empty() {
        return false;
    }
    // A multi-line script is read-only only when every non-empty line is; each
    // line keeps its own quoting, redirection, and segment checks.
    if command.contains(['\n', '\r']) {
        return command
            .split(['\n', '\r'])
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .all(|line| is_read_only_shell_command_for(line, style));
    }
    // POSIX shells can discard stderr or merge it into stdout without
    // writing a file; those two standalone tokens are removed before the
    // fail-closed redirection check, and only on POSIX. `find` grouping uses
    // the same narrow token removal, limited to segments that start with
    // `find`.
    let redirection_stripped = if style == PathStyle::Posix {
        strip_posix_safe_redirections(command)
    } else {
        command.to_owned()
    };
    let command = if style == PathStyle::Posix {
        strip_find_group_tokens(&redirection_stripped)
    } else {
        redirection_stripped
    };
    let command = command.trim();
    if command.is_empty()
        || command.contains(['`', '>', '<'])
        || has_unquoted_parentheses(command)
        || odd_quotes(command)
        || unquoted_expansion(command, style)
    {
        return false;
    }
    // Every `&` must be half of an `&&` separator: a lone `&` backgrounds a
    // command, and `a & b` runs two commands.
    if command.replace("&&", "").contains('&') {
        return false;
    }
    // A leading `cd <dir> &&` sets the directory for the read-only remainder.
    // The directory takes no option, the separator must be `&&`, and the
    // remainder still passes every segment rule below.
    let command = strip_leading_cd_prefix(command, style).unwrap_or(command);
    let mut saw_segment = false;
    for segment in command.split([';', '|', '&']) {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        saw_segment = true;
        if !read_only_shell_segment(segment, style) {
            return false;
        }
    }
    saw_segment
}

/// Returns whether one command carries an unquoted parenthesis.
///
/// A quoted name such as `"作文 (1).jpg"` is one literal word and stays
/// allowed; an unquoted parenthesis groups or substitutes in POSIX shells and
/// PowerShell alike and fails closed.
fn has_unquoted_parentheses(command: &str) -> bool {
    let mut single = false;
    let mut double = false;
    for character in command.chars() {
        if single {
            single = character != '\'';
            continue;
        }
        if double {
            double = character != '"';
            continue;
        }
        match character {
            '\'' => single = true,
            '"' => double = true,
            '(' | ')' => return true,
            _ => {}
        }
    }
    false
}

/// Returns the command after a safe leading `cd <dir> &&`, when present.
///
/// Only the first statement may be `cd` with one non-option directory, and
/// only `&&` may join it to the read-only remainder; `;`, `|`, a lone `&`, or
/// redirection around the `cd` stays refused.
fn strip_leading_cd_prefix(command: &str, style: PathStyle) -> Option<&str> {
    let index = find_unquoted_double_amp(command, style)?;
    let prefix = command[..index].trim();
    let rest = command[index + 2..].trim();
    if rest.is_empty() || has_unquoted_separator(prefix) {
        return None;
    }
    let words = shell_words(prefix, style)?;
    let [cd, directory] = words.as_slice() else {
        return None;
    };
    if cd != "cd" || directory.is_empty() || directory.starts_with('-') {
        return None;
    }
    Some(rest)
}

/// Returns whether `text` carries a shell separator outside quotes.
fn has_unquoted_separator(text: &str) -> bool {
    let mut single = false;
    let mut double = false;
    for character in text.chars() {
        if single {
            single = character != '\'';
            continue;
        }
        if double {
            double = character != '"';
            continue;
        }
        match character {
            '\'' => single = true,
            '"' => double = true,
            ';' | '|' | '&' => return true,
            _ => {}
        }
    }
    false
}

/// Finds the first `&&` outside quotes.
///
/// POSIX shells let a backslash escape the next character outside single
/// quotes; Windows PowerShell and `cmd.exe` treat it as a literal path
/// separator, so it never hides a quote or separator there.
fn find_unquoted_double_amp(command: &str, style: PathStyle) -> Option<usize> {
    let bytes = command.as_bytes();
    let mut single = false;
    let mut double = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if single {
            if byte == b'\'' {
                single = false;
            }
            index += 1;
            continue;
        }
        if double {
            if byte == b'\\' && style == PathStyle::Posix {
                index += 2;
                continue;
            }
            if byte == b'"' {
                double = false;
            }
            index += 1;
            continue;
        }
        match byte {
            b'\'' => {
                single = true;
                index += 1;
            }
            b'"' => {
                double = true;
                index += 1;
            }
            b'\\' if style == PathStyle::Posix => index += 2,
            b'&' if bytes.get(index + 1) == Some(&b'&') => return Some(index),
            _ => index += 1,
        }
    }
    None
}

/// Removes POSIX-safe stderr redirect tokens from one command.
///
/// Only the standalone tokens `2>/dev/null` and `2>&1` at a word boundary
/// outside quotes disappear. Every other `>` or `<`, a token attached to
/// another word or quoted, stays in the text for the caller to refuse.
fn strip_posix_safe_redirections(command: &str) -> String {
    const SAFE: [&str; 2] = ["2>/dev/null", "2>&1"];
    let chars: Vec<char> = command.chars().collect();
    let mut out = String::with_capacity(command.len());
    let mut single = false;
    let mut double = false;
    let mut i = 0;
    while i < chars.len() {
        let character = chars[i];
        if single {
            out.push(character);
            single = character != '\'';
            i += 1;
            continue;
        }
        if double {
            out.push(character);
            if character == '\\' {
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                    continue;
                }
            } else if character == '"' {
                double = false;
            }
            i += 1;
            continue;
        }
        match character {
            '\'' => {
                single = true;
                out.push(character);
                i += 1;
            }
            '"' => {
                double = true;
                out.push(character);
                i += 1;
            }
            '\\' => {
                out.push(character);
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            _ => {
                let previous = i.checked_sub(1).map(|index| chars[index]);
                let stripped = SAFE.iter().find_map(|token| {
                    let token: Vec<char> = token.chars().collect();
                    (chars.get(i..i + token.len()) == Some(token.as_slice())
                        && is_redirection_boundary(previous)
                        && is_redirection_boundary(chars.get(i + token.len()).copied()))
                    .then_some(token.len())
                });
                if let Some(length) = stripped {
                    i += length;
                } else {
                    out.push(character);
                    i += 1;
                }
            }
        }
    }
    out
}

/// Returns whether one character separates a bare shell token that a
/// redirection or grouping allowance recognizes.
fn is_word_separator(character: char) -> bool {
    character.is_whitespace() || matches!(character, '|' | ';' | '&')
}

/// Returns whether a boundary beside a bare token is a word boundary.
fn is_bare_token_boundary(character: Option<char>) -> bool {
    match character {
        None => true,
        Some(character) => is_word_separator(character),
    }
}

/// Returns whether a boundary beside `2>/dev/null` or `2>&1` is allowed.
///
/// A trailing `&` is refused so `2>/dev/null&` cannot hide backgrounding.
fn is_redirection_boundary(character: Option<char>) -> bool {
    match character {
        None => true,
        Some(character) => is_word_separator(character) && character != '&',
    }
}

/// Removes standalone `\(` and `\)` group tokens from `find` segments.
///
/// A token is recognized only outside quotes, only when it stands alone as a
/// word, and only after a segment whose first word is a literal `find`. Every
/// other parenthesis or backslash stays in the text for the caller to refuse,
/// and stripping stops at `;`, `|`, and `&` so another command's segment
/// cannot borrow the allowance.
fn strip_find_group_tokens(command: &str) -> String {
    let chars: Vec<char> = command.chars().collect();
    let mut out = String::with_capacity(command.len());
    let mut single = false;
    let mut double = false;
    let mut i = 0;
    let mut in_word = false;
    let mut first_word = String::new();
    let mut first_word_quoted = false;
    let mut words_in_segment = 0;
    let mut first_word_is_find = false;
    while i < chars.len() {
        let character = chars[i];
        if single {
            out.push(character);
            single = character != '\'';
            i += 1;
            continue;
        }
        if double {
            out.push(character);
            if character == '\\' {
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                    continue;
                }
            } else if character == '"' {
                double = false;
            }
            i += 1;
            continue;
        }
        let standalone_group = character == '\\'
            && matches!(chars.get(i + 1), Some('(' | ')'))
            && first_word_is_find
            && !in_word
            && is_bare_token_boundary(i.checked_sub(1).and_then(|index| chars.get(index)).copied())
            && is_bare_token_boundary(chars.get(i + 2).copied());
        if standalone_group {
            i += 2;
            continue;
        }
        match character {
            '\'' => {
                single = true;
                in_word = true;
                if words_in_segment == 0 {
                    first_word_quoted = true;
                }
                out.push(character);
                i += 1;
            }
            '"' => {
                double = true;
                in_word = true;
                if words_in_segment == 0 {
                    first_word_quoted = true;
                }
                out.push(character);
                i += 1;
            }
            character if is_word_separator(character) => {
                if in_word {
                    if words_in_segment == 0 {
                        first_word_is_find = !first_word_quoted && first_word == "find";
                    }
                    words_in_segment += 1;
                    in_word = false;
                }
                if matches!(character, '|' | ';' | '&') {
                    words_in_segment = 0;
                    first_word_is_find = false;
                    first_word.clear();
                    first_word_quoted = false;
                }
                out.push(character);
                i += 1;
            }
            '\\' => {
                out.push(character);
                in_word = true;
                if words_in_segment == 0 {
                    first_word_quoted = true;
                }
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            character => {
                in_word = true;
                if words_in_segment == 0 {
                    first_word.push(character);
                }
                out.push(character);
                i += 1;
            }
        }
    }
    out
}

/// Returns whether a character lets a shell read words the classifier cannot.
///
/// PowerShell treats the Unicode quotation marks as quotes, and POSIX shells
/// treat the Unicode dashes as option prefixes, so `rg “--pre=x” y` would
/// look like one literal word to an ASCII-only splitter. Non-ASCII whitespace
/// and control characters split or hide words the same way. `cmd.exe` also
/// expands `%VAR%` and strips `^` as an escape, so the whitelist refuses both
/// on every platform; a read-only command rarely needs them.
fn has_ambiguous_shell_character(command: &str) -> bool {
    command.chars().any(|character| {
        matches!(
            character,
            '^' | '%'
                | '\u{00AB}'
                | '\u{00BB}'
                | '\u{2010}'..='\u{2015}'
                | '\u{2018}'..='\u{201F}'
                | '\u{2032}'..='\u{2037}'
                | '\u{2039}'..='\u{203A}'
                | '\u{2212}'
                | '\u{300C}'..='\u{300F}'
                | '\u{FE58}'
                | '\u{FE63}'
                | '\u{FF02}'
                | '\u{FF07}'
                | '\u{FF0D}'
        ) || (!character.is_ascii() && (character.is_control() || character.is_whitespace()))
    })
}

/// Returns whether one command segment starts with a read-only command and
/// carries no flag that can write or execute.
///
/// A flag can be attached to its option (`-oFILE`, `-s2020`, `--exec=rm`), so
/// a short-option cluster is inspected letter by letter rather than compared
/// whole: `fd -xrm` runs a command exactly as `fd -x rm` does. The words are
/// split with shell quoting removed, so `find '-delete'` is the same command.
fn read_only_shell_segment(segment: &str, style: PathStyle) -> bool {
    let Some(words) = shell_words(segment, style) else {
        return false;
    };
    let Some((command, args)) = words.split_first() else {
        return false;
    };
    let command = command.as_str();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // Windows PowerShell's directory listing (including the `ls` alias) is
    // read-only with its safe parameters; `cmd.exe` switches and unknown
    // parameters stay refused.
    if style == PathStyle::Windows
        && (command.eq_ignore_ascii_case("get-childitem")
            || command.eq_ignore_ascii_case("dir")
            || command.eq_ignore_ascii_case("ls"))
    {
        return powershell_directory_list_is_read_only(&args);
    }
    if style == PathStyle::Windows
        && let Some(cmdlet) = PowerShellReadOnlyCmdlet::parse(command)
    {
        return cmdlet.arguments_are_read_only(&args);
    }
    if style == PathStyle::Windows {
        // Native Windows executables parse `\"` through CRT
        // `CommandLineToArgvW` as an escaped literal quote, whereas
        // PowerShell and `cmd.exe` treat `\` as a path separator. Windows
        // PowerShell 5.1 also collapses `""` inside a double-quoted argument
        // into an unescaped literal `"` when forwarding to native binaries
        // (turning `fd "a"" -x calc.exe ""b"` into `fd.exe "a" -x calc.exe "b"`).
        // Refusing both sequences here closes those parser desyncs for `neha`
        // and every native command while keeping PowerShell cmdlet paths like
        // `Get-ChildItem "C:\Users\"` allowed above.
        if segment.contains("\\\"") || segment.contains("\"\"") {
            return false;
        }
        // PowerShell parses single-dash words as parameter names on its
        // cmdlets and aliases, `cmd.exe` utilities parse `/`-prefixed words as
        // switches (for example `sort /o out.txt`), and PowerShell resolves
        // `where` to `Where-Object`. Only the explicit PowerShell cmdlet
        // allowlists above accept Windows switches, so every other single-dash
        // switch, slash switch, and `where` fail closed.
        if command.eq_ignore_ascii_case("where")
            || args
                .iter()
                .any(|arg| (arg.starts_with('-') && !arg.starts_with("--")) || arg.starts_with('/'))
        {
            return false;
        }
    }
    // The `neha` CLI is never trusted as a whole: only its named read-only
    // subcommands, with their exact arguments, classify as read-only.
    if command == "neha" {
        return read_only_neha_cli(&args);
    }
    if !READ_ONLY_COMMANDS.contains(&command) {
        return false;
    }
    // An option this list does not name may write a file, run a program, or
    // change the machine; a bare `--` is refused too, so no value is ever
    // mistaken for a command's own argument in the checks below. `echo` is
    // the one command exempt: no option it parses does any of these, so a
    // dash word is text to print.
    if command != "echo"
        && args
            .iter()
            .any(|arg| arg.starts_with("--") && !long_option_is_read_only(arg))
    {
        return false;
    }
    match command {
        // `find` can run a command or delete through a predicate flag.
        "find" => !args.iter().any(|arg| {
            [
                "-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprintf", "-fls",
            ]
            .iter()
            .any(|flag| arg.starts_with(flag))
        }),
        // `fd` runs a command with `-x`, `-X`, `--exec`, or `--exec-batch`;
        // the option may carry its value attached.
        "fd" => !args.iter().any(|arg| {
            arg.starts_with("--exec") || short_cluster_has(arg, 'x') || short_cluster_has(arg, 'X')
        }),
        // `rg --pre` (and `--pre=COMMAND`) runs a command to produce input.
        "rg" => !args
            .iter()
            .any(|arg| *arg == "--pre" || arg.starts_with("--pre=")),
        "git" => read_only_git(&args),
        // `env` with a flag can run a program: `env -S '<command>'` splits and
        // executes its text, and every other flag changes the run. Only bare
        // assignments are inert.
        "env" => {
            !args.iter().any(|arg| arg.starts_with('-')) && args.iter().all(|arg| arg.contains('='))
        }
        // `file -C` compiles the magic database, which writes a cache file.
        "file" => !args.iter().any(|arg| short_cluster_has(arg, 'C')),
        // `date -s` (and its attached form) and `date --set` set the clock;
        // macOS and BSD `date` take the new time as a positional argument
        // (`date 010100002026`), so any non-option word is refused.
        "date" => {
            !args
                .iter()
                .any(|arg| arg.starts_with("--set") || short_cluster_has(arg, 's'))
                && !args.iter().any(|arg| !arg.starts_with('-'))
        }
        // `printf -v VAR ...` (bash and other POSIX shells) assigns a shell
        // variable and can rewrite `PATH` or `HOME` for the rest of the
        // command. Printing a format string needs no option, so any
        // dash-prefixed argument is refused.
        "printf" => !args.iter().any(|arg| arg.starts_with('-')),
        // `echo` prints its words: `-n`, `-e`, and `-E` only change the
        // output, so a dash word such as the `---` separator is text, not an
        // option. A bare `--` is refused as for every command.
        "echo" => !args.contains(&"--"),
        // `hostname NAME` renames the machine.
        "hostname" => args.is_empty(),
        // `tree -o FILE` writes a report; a cluster may carry the value.
        "tree" => !args
            .iter()
            .any(|arg| arg.starts_with("--output") || short_cluster_has(arg, 'o')),
        // `sort -o FILE` (and its attached or long forms) writes its output to
        // a file instead of stdout.
        "sort" => !args
            .iter()
            .any(|arg| arg.starts_with("--output") || short_cluster_has(arg, 'o')),
        // `df --sync` flushes every filesystem to disk before reporting.
        "df" => !args.iter().any(|arg| arg.starts_with("--sync")),
        // `free -s` never returns, and `-c` repeats with a pause between
        // prints (`--count` passes the shared long-option list on its own).
        // An inspection takes one snapshot.
        "free" => !args.iter().any(|arg| {
            short_cluster_has(arg, 's')
                || short_cluster_has(arg, 'c')
                || arg.starts_with("--seconds")
                || arg.starts_with("--count")
        }),
        // `command` normally runs its arguments as a program; only the `-v`
        // lookup form reports a name's resolution and runs nothing. At least
        // one target is required and no later argument may look like an
        // option, so `command rm -rf /` and `command -v -p x` stay refused.
        "command" => {
            args.len() >= 2 && args[0] == "-v" && !args[1..].iter().any(|arg| arg.starts_with('-'))
        }
        _ => true,
    }
}

/// Returns whether the `neha` CLI subcommand and its arguments are read-only.
///
/// Only the named listing and Page-show forms pass, and each takes its exact
/// arguments. `/json`-style flags, write commands, and the bare program stay
/// refused. `page get` writes a file and `file list` does not exist, so both
/// stay refused.
fn read_only_neha_cli(args: &[&str]) -> bool {
    let Some((family, rest)) = args.split_first() else {
        return false;
    };
    let Some((subcommand, rest)) = rest.split_first() else {
        return false;
    };
    let list_flags = rest.is_empty() || rest == ["--json"];
    match (*family, *subcommand) {
        ("library", "list")
        | ("task", "list")
        | ("board", "list")
        | ("bot", "list")
        | ("computer", "list")
        | ("automation", "list")
        | ("group", "list")
        | ("skill", "list") => list_flags,
        ("page", "list") => list_flags || matches!(rest, ["--bot", id] if safe_cli_value(id)),
        ("page", "show") => matches!(rest, [id] if safe_cli_value(id)),
        _ => false,
    }
}

/// Returns whether a PowerShell directory listing carries only read-only
/// parameters.
///
/// Paths and quoted literals stand on their own; every parameter name is
/// checked against the small read-only set, so `-OutFile`, `/s`, and any
/// unknown switch fail closed.
fn powershell_directory_list_is_read_only(args: &[&str]) -> bool {
    let mut index = 0;
    while let Some(arg) = args.get(index).copied() {
        if arg.is_empty() || arg.starts_with('/') || arg.starts_with("--") {
            return false;
        }
        if let Some(name) = arg.strip_prefix('-') {
            let name = name.to_ascii_lowercase();
            match name.as_str() {
                "recurse" | "force" | "name" | "file" | "directory" | "hidden" | "readonly"
                | "system" => index += 1,
                "path" | "literalpath" | "filter" | "include" | "exclude" | "depth"
                | "attributes" | "erroraction" | "errorvariable" => {
                    let Some(value) = args.get(index + 1).copied() else {
                        return false;
                    };
                    if !safe_cli_value(value) {
                        return false;
                    }
                    index += 2;
                }
                _ => return false,
            }
        } else {
            index += 1;
        }
    }
    true
}

/// The Windows PowerShell cmdlets whose whole output is a read of the machine.
///
/// Each cmdlet carries its own small parameter whitelist below: a switch that
/// can write (`-OutFile`), capture output into a variable (`-OutVariable`), or
/// is unknown fails closed.
#[derive(Clone, Copy)]
enum PowerShellReadOnlyCmdlet {
    GetContent,
    SelectString,
    GetLocation,
    TestPath,
    GetItem,
    MeasureObject,
}

/// The parameters one read-only PowerShell cmdlet accepts.
struct PowerShellParameters {
    switches: &'static [&'static str],
    values: &'static [&'static str],
    positional: bool,
}

impl PowerShellReadOnlyCmdlet {
    /// Reads one cmdlet name, ignoring ASCII case as PowerShell does.
    fn parse(command: &str) -> Option<Self> {
        [
            ("get-content", Self::GetContent),
            ("select-string", Self::SelectString),
            ("get-location", Self::GetLocation),
            ("test-path", Self::TestPath),
            ("get-item", Self::GetItem),
            ("measure-object", Self::MeasureObject),
        ]
        .into_iter()
        .find_map(|(name, cmdlet)| command.eq_ignore_ascii_case(name).then_some(cmdlet))
    }

    /// Returns whether the arguments stay inside this cmdlet's read-only
    /// whitelist.
    fn parameters(self) -> PowerShellParameters {
        match self {
            Self::GetContent => PowerShellParameters {
                switches: &["raw", "asbytestream"],
                values: &[
                    "path",
                    "literalpath",
                    "totalcount",
                    "head",
                    "tail",
                    "first",
                    "last",
                    "readcount",
                    "encoding",
                    "delimiter",
                    "filter",
                    "include",
                    "exclude",
                    "erroraction",
                ],
                positional: true,
            },
            Self::SelectString => PowerShellParameters {
                switches: &[
                    "simplematch",
                    "casesensitive",
                    "notmatch",
                    "allmatches",
                    "quiet",
                    "list",
                    "raw",
                    "noemphasis",
                ],
                values: &[
                    "pattern",
                    "path",
                    "literalpath",
                    "include",
                    "exclude",
                    "encoding",
                    "context",
                    "culture",
                    "erroraction",
                ],
                positional: true,
            },
            Self::GetLocation => PowerShellParameters {
                switches: &["stack"],
                values: &["psprovider", "psdrive", "erroraction"],
                positional: false,
            },
            Self::TestPath => PowerShellParameters {
                switches: &["isvalid"],
                values: &[
                    "path",
                    "literalpath",
                    "pathtype",
                    "filter",
                    "include",
                    "exclude",
                    "newerthan",
                    "olderthan",
                    "erroraction",
                ],
                positional: true,
            },
            Self::GetItem => PowerShellParameters {
                switches: &["force"],
                values: &[
                    "path",
                    "literalpath",
                    "filter",
                    "include",
                    "exclude",
                    "stream",
                    "erroraction",
                ],
                positional: true,
            },
            Self::MeasureObject => PowerShellParameters {
                switches: &[
                    "line",
                    "word",
                    "character",
                    "ignorewhitespace",
                    "ignorecase",
                    "allstats",
                    "sum",
                    "average",
                    "maximum",
                    "minimum",
                    "standarddeviation",
                ],
                values: &["property", "erroraction"],
                positional: true,
            },
        }
    }

    /// Returns whether one cmdlet call names only read-only parameters.
    fn arguments_are_read_only(self, args: &[&str]) -> bool {
        let spec = self.parameters();
        let mut index = 0;
        while let Some(arg) = args.get(index).copied() {
            if arg.is_empty() || arg.starts_with('/') || arg.starts_with("--") {
                return false;
            }
            if let Some(name) = arg.strip_prefix('-') {
                let name = name.to_ascii_lowercase();
                if spec.switches.contains(&name.as_str()) {
                    index += 1;
                } else if spec.values.contains(&name.as_str()) {
                    let Some(value) = args.get(index + 1).copied() else {
                        return false;
                    };
                    if !safe_cli_value(value) {
                        return false;
                    }
                    index += 2;
                } else {
                    return false;
                }
            } else if spec.positional {
                index += 1;
            } else {
                return false;
            }
        }
        true
    }
}

/// Returns whether a CLI argument is a plain value rather than an option.
fn safe_cli_value(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-')
}

/// Splits one command segment into the words the shell would pass.
///
/// Quotes are removed and a quoted word stays one word, so a flag hidden in
/// quotes (`find '-delete'`) is checked as the flag it becomes. On POSIX a
/// backslash escapes the next character outside single quotes; on Windows it
/// is always a literal path separator. `None` means the text cannot be split
/// with certainty, which fails closed.
fn shell_words(segment: &str, style: PathStyle) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut single = false;
    let mut double = false;
    let mut characters = segment.chars();
    while let Some(character) = characters.next() {
        if single {
            if character == '\'' {
                single = false;
            } else {
                current.push(character);
            }
            continue;
        }
        if double {
            match character {
                '"' => double = false,
                '\\' if style == PathStyle::Posix => current.push(characters.next()?),
                _ => current.push(character),
            }
            continue;
        }
        match character {
            '\'' => {
                single = true;
                in_word = true;
            }
            '"' => {
                double = true;
                in_word = true;
            }
            '\\' if style == PathStyle::Posix => {
                current.push(characters.next()?);
                in_word = true;
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            c => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if single || double {
        return None;
    }
    if in_word {
        words.push(current);
    }
    Some(words)
}

/// Returns whether one short-option argument names `flag`.
///
/// A cluster carries one flag letter per character, and an option that takes
/// a value may attach it, so both `-x` and `-xrm` name `x`. A long option
/// starts with two dashes and never matches a short flag.
fn short_cluster_has(argument: &str, flag: char) -> bool {
    argument
        .strip_prefix('-')
        .filter(|cluster| !cluster.starts_with('-'))
        .is_some_and(|cluster| cluster.chars().any(|candidate| candidate == flag))
}

/// Returns whether the arguments of a `git` segment are read-only.
///
/// Only the listed subcommands are allowed, and every one of them refuses
/// `--output`, which would write a file.
fn read_only_git(args: &[&str]) -> bool {
    let Some((subcommand, rest)) = args.split_first() else {
        return false;
    };
    let read_only = match *subcommand {
        "status" | "log" | "diff" | "show" | "rev-parse" | "ls-files" => true,
        // `git branch --list` only lists branches, but a later short option
        // (`-d`, `-D`, `-m`, `-M`, `-c`, `-C`, `-f`, `-u`) still deletes,
        // renames, copies, forces, or sets the upstream of a branch. A cluster
        // carries the same letters and is refused the same way.
        "branch" => {
            rest.first() == Some(&"--list")
                && !rest.iter().any(|arg| {
                    ['d', 'D', 'm', 'M', 'c', 'C', 'f', 'u']
                        .iter()
                        .any(|flag| short_cluster_has(arg, *flag))
                })
        }
        _ => false,
    };
    read_only
        && !rest.iter().any(|arg| {
            arg.starts_with("--output")
                || arg.starts_with("-O")
                // `--ext-diff` runs the configured external diff driver, and
                // `--textconv` runs a configured text converter.
                || arg.starts_with("--ext-diff")
                || arg.starts_with("--textconv")
        })
}

/// Returns whether one command line expands a glob or a variable.
///
/// The classifier sees the text before the shell expands it, and an unquoted
/// `*` can turn into an option (`date *` with a file named `-s2020`), so any
/// unquoted expansion counts as a mutation. PowerShell also splits an unquoted
/// comma into array elements (`rg "a","--pre=evil" x`) and expands an unquoted
/// `@` as splatting (`rg @args x`), so both count as expansions too. A
/// single-quoted form is literal text and stays allowed; inside double quotes
/// a `$` still expands. On POSIX, a leading `~` or `~/...` word is an allowed
/// home path while `~user` and a mid-word `~` stay refused; Windows keeps
/// refusing unquoted `~`.
fn unquoted_expansion(command: &str, style: PathStyle) -> bool {
    let mut single = false;
    let mut double = false;
    let mut word_start = true;
    let mut characters = command.chars().peekable();
    while let Some(character) = characters.next() {
        if single {
            if character == '\'' {
                single = false;
            }
            continue;
        }
        if double {
            match character {
                '"' => double = false,
                '$' => return true,
                // PowerShell and cmd.exe treat a backslash as a path
                // separator, not an escape, so a quoted Windows path stays
                // one literal word.
                '\\' if style == PathStyle::Windows => {}
                '\\' => return true,
                _ => {}
            }
            continue;
        }
        match character {
            '\'' => {
                single = true;
                word_start = false;
            }
            '"' => {
                double = true;
                word_start = false;
            }
            character if is_word_separator(character) => word_start = true,
            '~' if style == PathStyle::Posix
                && word_start
                && tilde_is_home_prefix(characters.peek().copied()) =>
            {
                word_start = false;
            }
            // A Windows shell uses backslash as a path separator rather than
            // an escape, so a Windows path stays allowed; POSIX keeps refusing
            // a backslash outside quotes.
            '\\' if style == PathStyle::Windows => word_start = false,
            '$' | '*' | '?' | '[' | ']' | '{' | '}' | '~' | '\\' | ',' | '@' => return true,
            _ => word_start = false,
        }
    }
    false
}

/// Returns whether the character after a `~` keeps it a home path prefix.
///
/// `~` alone and `~/...` name the home directory; a separator ends the word.
/// Anything else (`~user`, `~foo`, `~]`) makes the `~` an expansion to refuse.
fn tilde_is_home_prefix(next: Option<char>) -> bool {
    match next {
        None => true,
        Some('/') => true,
        Some(character) => is_word_separator(character),
    }
}

/// Returns whether a command carries an odd number of one quote character.
///
/// An unclosed quote means the shell folds the rest of the text into one
/// argument, so the segment split above cannot be trusted.
fn odd_quotes(command: &str) -> bool {
    ['\'', '"'].into_iter().any(|quote| {
        command
            .chars()
            .filter(|candidate| *candidate == quote)
            .count()
            % 2
            == 1
    })
}

/// The cautions one call's Approval Card carries.
///
/// A shell command the classifier proves read-only changes nothing, so it
/// carries no "cannot be undone" badge; every other shell command and every
/// other execution or write tool keeps the caution.
#[must_use]
pub fn cautions_for_call(tool: &str, arguments: &Value) -> Vec<Caution> {
    cautions_for_call_for(tool, arguments, PathStyle::Posix)
}

/// Returns the cautions for one call under the target's path style.
///
/// The recorder passes the card's actual path style so a Windows read-only
/// PowerShell listing drops its caution just as a POSIX listing does.
#[must_use]
pub fn cautions_for_call_for(tool: &str, arguments: &Value, style: PathStyle) -> Vec<Caution> {
    if tool == neha_loop::tools::SHELL
        && arguments
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|command| is_read_only_shell_command_for(command, style))
    {
        return Vec::new();
    }
    cautions(tool)
}

/// The cautions the User reads before allowing the action.
///
/// The tools that change the machine carry the caution that the action cannot
/// be undone. Every other tool carries no caution: whether an action changes
/// sign-in or security settings, or shares data outside the Chat, is not
/// derivable from the tool alone.
pub fn cautions(tool: &str) -> Vec<Caution> {
    match tool {
        neha_loop::tools::SHELL
        | neha_loop::tools::PROCESS_START
        | neha_loop::tools::WRITE_FILE
        | neha_loop::tools::RUN_SKILL_SCRIPT => vec![Caution::NotUndoable],
        _ => Vec::new(),
    }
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
/// `get_draft` and `list_labels` read; `draft_reply` and `label_message`
/// write. Only a name whose first verb is a read and whose remaining write
/// verbs are these objects is read.
const MAIL_OBJECT_VERBS: [&str; 11] = [
    "draft", "drafts", "flag", "flags", "label", "labels", "spam", "star", "stars", "trash",
    "trashed",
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
    // A read verb may take a mail object that is also a write verb.
    if let Some(first) = tokens.first()
        && READ_VERBS.contains(&first.as_str())
        && tokens[1..]
            .iter()
            .filter(|token| WRITE_VERBS.contains(&token.as_str()))
            .all(|token| MAIL_OBJECT_VERBS.contains(&token.as_str()))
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

/// The skill and script a `run_skill_script` call names.
pub fn script_fields(call: &LoopCall) -> (Option<&str>, Option<&str>) {
    neha_record::approval_text::script_fields(&call.arguments)
}

impl ScriptCall {
    /// The identity the action records and a card names.
    pub fn identity(&self) -> neha_loop::ScriptIdentity {
        neha_loop::ScriptIdentity {
            skill: self.skill,
            name: self.name.clone(),
            sha256: self.sha256.clone(),
        }
    }
}

/// One script call, resolved against the skills the Bot may use.
pub struct ScriptCall {
    /// The skill's identifier, which the run and its rules name.
    pub skill: Id,
    /// The script's file name within the skill.
    pub name: String,
    /// The digest of the script's bytes, which the Computer receives.
    pub sha256: String,
}

/// Resolves a `run_skill_script` call to the skill and script it names.
///
/// A call whose skill or script the Bot cannot use never runs, so it asks
/// nobody and matches no rule; the reason becomes its failed result. The
/// lookup sees only the skills this Bot may use, so a Bot's private skill can
/// never be reached through another Bot's name.
pub fn script_call(state: &State, bot: Id, call: &LoopCall) -> Result<Option<ScriptCall>, String> {
    if call.tool != neha_loop::tools::RUN_SKILL_SCRIPT {
        return Ok(None);
    }
    let (Some(skill_name), Some(script_name)) = script_fields(call) else {
        return Err("the run_skill_script call names no skill and script".to_owned());
    };
    let mut named = state
        .skills_of(bot)
        .into_iter()
        .filter(|skill| skill.name == skill_name);
    let Some(skill) = named.next() else {
        return Err(format!("the Bot has no skill named {skill_name:?}"));
    };
    if named.next().is_some() {
        // Two enabled skills with one name are not a choice the Space can
        // make for the User; the call fails instead of guessing.
        return Err(format!(
            "more than one enabled skill is named {skill_name:?}"
        ));
    }
    let Some(script) = skill
        .scripts
        .iter()
        .find(|candidate| candidate.name == script_name)
    else {
        return Err(format!(
            "the skill {skill_name:?} carries no script named {script_name:?}"
        ));
    };

    Ok(Some(ScriptCall {
        skill: skill.id,
        name: script_name.to_owned(),
        sha256: script.sha256.clone(),
    }))
}

/// Returns whether a lasting rule covers one action.
#[cfg(any(test, feature = "test-support"))]
pub fn rule_matches(rule: &RuleView, call: &LoopCall) -> bool {
    rule_matches_at_for(rule, call, None, None, PathStyle::Posix)
}

pub fn rule_matches_at_for(
    rule: &RuleView,
    call: &LoopCall,
    cwd: Option<&str>,
    script: Option<&ScriptCall>,
    style: PathStyle,
) -> bool {
    rule_matches_at_for_target(rule, call, cwd, script, style, false)
}

/// Matches one rule on one target.
///
/// An Allow shell prefix uses the same word-boundary and safe-form judgment on
/// Local, Hosted, and SSH targets; the `_ssh` argument stays for the existing
/// call sites. An Ask rule keeps the wider textual prefix.
pub fn rule_matches_at_for_target(
    rule: &RuleView,
    call: &LoopCall,
    cwd: Option<&str>,
    script: Option<&ScriptCall>,
    style: PathStyle,
    _ssh: bool,
) -> bool {
    if rule.tool != neha_loop::tools::approval_tool(&call.tool) || rule.server.is_some() {
        return false;
    }
    // A script rule matches one installed skill and one of its scripts, and a
    // rule written before identities existed matches no script call at all.
    if rule.tool == neha_loop::tools::RUN_SKILL_SCRIPT {
        let (Some(rule_skill), Some(script)) = (rule.skill, script) else {
            return false;
        };
        return rule_skill == script.skill && rule.script.as_deref() == Some(script.name.as_str());
    }
    if let Some(prefix) = &rule.command_prefix {
        let Some(command) = call.arguments.get("command").and_then(Value::as_str) else {
            return false;
        };

        // An Ask rule is a textual prefix: broadening its reach only asks
        // more, and existing records may contain partial command words. Only
        // an Allow rule can silently widen permission, so only it needs the
        // command-word boundary and the safe-form judgment, on every target.
        return if rule.effect == RuleEffect::Allow {
            allow_command_matches(command, prefix, style)
        } else {
            // Ask rules keep the recorded textual prefix, including a partial
            // command word.
            command.trim_start().starts_with(prefix.as_str())
        };
    }
    if let Some(prefix) = &rule.path_prefix {
        let Some(path) = call.arguments.get("path").and_then(Value::as_str) else {
            return false;
        };

        return path_matches_at_for(path, prefix, cwd, style);
    }

    true
}

/// Returns whether a shell command starts with a rule's prefix at a word
/// boundary.
///
/// A lasting prefix names a command word (`ls`, `git status`), not a string
/// fragment: `ls` must not cover `lsof` or `lsblk`. A half-typed command line
/// often starts with whitespace, so leading whitespace is ignored. A prefix
/// that itself contains whitespace keeps its meaning, and one that ends in
/// whitespace already carries the boundary. A record written before rule
/// validation could name an empty shell prefix, which always meant every
/// command on its Computer; it keeps that meaning, and no current command can
/// write one. This is the one command-prefix rule both matching and ask-rule
/// coverage read.
fn command_prefix_matches(command: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    let command = command.trim_start_matches([' ', '\t']);
    let Some(rest) = command.strip_prefix(prefix) else {
        return false;
    };
    rest.is_empty()
        || rest.starts_with([' ', '\t'])
        || prefix.ends_with(' ')
        || prefix.ends_with('\t')
}

/// Returns whether an Allow shell prefix covers one command.
///
/// The command must be a single safe statement, a safe POSIX stderr redirect,
/// or a pipeline whose right-hand stages are proven read-only. The prefix then
/// has to match at a command-word boundary against the command as written. On
/// Windows, where command names ignore ASCII case, the comparison folds case so
/// a lowercase derived prefix still covers `Get-ChildItem`; the command's path
/// is never folded, so `./git` or `C:\tmp\git.exe` stays a different command.
fn allow_command_matches(command: &str, prefix: &str, style: PathStyle) -> bool {
    let Some(first_stage) = allow_shell_first_stage(command, style) else {
        return false;
    };
    if command_prefix_matches(&first_stage, prefix) {
        return true;
    }
    style == PathStyle::Windows
        && command_prefix_matches(&fold_first_word(&first_stage), &fold_first_word(prefix))
}

/// Lowercases ASCII letters in the leading shell word only.
///
/// Windows resolves command names case-insensitively, while a subcommand or
/// argument after the first space keeps its exact spelling.
fn fold_first_word(text: &str) -> String {
    let text = text.trim_start_matches([' ', '\t']);
    match text.find([' ', '\t']) {
        Some(index) => format!("{}{}", text[..index].to_ascii_lowercase(), &text[index..]),
        None => text.to_ascii_lowercase(),
    }
}

/// Returns the first stage of a shell command whose whole form an Allow prefix
/// may cover, or `None` when the form needs a one-time User answer.
///
/// A safe form is one statement (with POSIX `2>&1` or `2>/dev/null` redirected
/// away) or a pipeline whose stages after the first are each proven read-only.
/// Any other statement separator, backgrounding, substitution, redirection,
/// parenthesis, or unbalanced quote is refused rather than judged by a prefix.
fn allow_shell_first_stage(command: &str, style: PathStyle) -> Option<String> {
    if style == PathStyle::Windows && command.contains('\'') {
        return None;
    }
    if has_ambiguous_shell_character(command) {
        return None;
    }
    let stripped = if style == PathStyle::Posix {
        strip_posix_safe_redirections(command)
    } else {
        command.to_owned()
    };
    if stripped.trim().is_empty() {
        return None;
    }
    let mut single = false;
    let mut double = false;
    let mut pipes = Vec::new();
    let mut characters = stripped.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        if single {
            if character == '\'' {
                single = false;
            }
            continue;
        }
        if double {
            match character {
                '"' => double = false,
                '`' => return None,
                '$' if characters.peek().is_some_and(|&(_, next)| next == '(') => {
                    return None;
                }
                '\\' if style == PathStyle::Posix => {
                    characters.next()?;
                }
                _ => {}
            }
            continue;
        }
        match character {
            '\'' => single = true,
            '"' => double = true,
            '`' | ';' | '&' | '>' | '<' | '(' | ')' | '\n' | '\r' => return None,
            '$' if characters.peek().is_some_and(|&(_, next)| next == '(') => {
                return None;
            }
            '\\' if style == PathStyle::Posix => {
                characters.next()?;
            }
            '|' => {
                if characters.peek().is_some_and(|&(_, next)| next == '|') {
                    return None;
                }
                pipes.push(index);
            }
            other
                if other != ' '
                    && other != '\t'
                    && (other.is_whitespace() || other.is_control()) =>
            {
                return None;
            }
            _ => {}
        }
    }
    if single || double {
        return None;
    }
    let mut stage_start = 0;
    let mut first = None;
    for pipe in pipes {
        let stage = stripped[stage_start..pipe].trim();
        if stage.is_empty() {
            return None;
        }
        if first.is_none() {
            first = Some(stage.to_owned());
        } else if !is_read_only_shell_command_for(stage, style) {
            return None;
        }
        stage_start = pipe + 1;
    }
    let stage = stripped[stage_start..].trim();
    if stage.is_empty() {
        return None;
    }
    match first {
        Some(first) => {
            if !is_read_only_shell_command_for(stage, style) {
                return None;
            }
            Some(first)
        }
        None => Some(stage.to_owned()),
    }
}

/// The canonical first word of one command path.
///
/// The basename follows the target's path style, then folds ASCII case (a
/// Windows command name is case-insensitive, and a POSIX prefix records the
/// same name for `/usr/bin/git` and `git`), drops a trailing `.exe`, and drops
/// a trailing version suffix such as `python3.12` or `node20`. An empty result
/// names nothing.
fn normalize_shell_word(word: &str, style: PathStyle) -> Option<String> {
    let base = match style {
        PathStyle::Posix => word.rsplit('/').next()?,
        PathStyle::Windows => word.rsplit(['/', '\\']).next()?,
    };
    let mut name = base.to_ascii_lowercase();
    if let Some(stripped) = name.strip_suffix(".exe") {
        name = stripped.to_owned();
    }
    let version_start = name
        .char_indices()
        .rev()
        .take_while(|&(_, character)| character.is_ascii_digit() || character == '.')
        .last()
        .map(|(index, _)| index)
        .unwrap_or(name.len());
    let suffix = &name[version_start..];
    if !suffix.is_empty() && suffix.chars().any(|character| character.is_ascii_digit()) {
        name.truncate(version_start);
    }
    if name.is_empty()
        || !name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-' | '+')
        })
    {
        return None;
    }
    Some(name)
}

/// Returns whether a normalized first word must never become a lasting rule.
///
/// Interpreters, wrappers, and destructive programs can run or destroy whatever
/// a later word names, so consenting to the program once authorizes far more
/// than the action the User saw. Shell builtins that change the shell's own
/// state are refused for the same reason.
fn unsafe_shell_word(word: &str) -> bool {
    matches!(
        word,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "cmd"
            | "powershell"
            | "pwsh"
            | "node"
            | "ruby"
            | "perl"
            | "rm"
            | "mv"
            | "dd"
            | "curl"
            | "wget"
            | "sudo"
            | "env"
            | "xargs"
            | "nohup"
            | "timeout"
            | "exec"
            | "eval"
            | "open"
            | "start"
            | "command"
            | "cd"
            | "export"
            | "unset"
            | "set"
            | "source"
            | "alias"
            | "unalias"
            | "trap"
            | "builtin"
            | "kill"
            | "time"
            | "watch"
            | "nice"
            | "stdbuf"
            | "setsid"
            | "npx"
            | "pnpx"
            | "parallel"
            | "ssh"
    ) || word.starts_with("python")
        || word.starts_with("powershell")
        || word.starts_with("start-")
}

/// Returns whether a leading shell word is an environment assignment.
fn looks_like_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic() || character == '_')
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// Returns whether a later word names a plain subcommand a lasting prefix can
/// carry.
fn safe_prefix_word(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && word
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
}

/// The flat subcommand-style CLIs whose lasting prefix carries one subcommand.
///
/// `docker` (with its `compose` family) and `neha` (with its family and
/// subcommand) are handled separately because their prefixes carry three words.
const SUBCOMMAND_CLIS: [&str; 7] = ["git", "cargo", "npm", "pnpm", "yarn", "kubectl", "gh"];

/// Returns the shell prefix an "Always allow" records for one command.
///
/// This is the one authority for both the Approval card's lasting scope and the
/// Rule it writes. A command that is compound, prefixed by an environment
/// assignment, starts with an interpreter/wrapper/destructive program, or names
/// a subcommand CLI without its subcommand (or with a global option before it)
/// makes no lasting rule at all.
fn lasting_shell_prefix(command: &str, style: PathStyle) -> Option<String> {
    let first_stage = allow_shell_first_stage(command, style)?;
    let words = shell_words(first_stage.trim(), style)?;
    let first = words.first()?;
    if looks_like_env_assignment(first) {
        return None;
    }
    let word = normalize_shell_word(first, style)?;
    if unsafe_shell_word(&word) {
        return None;
    }
    if word == "neha" {
        let family = words.get(1)?;
        let subcommand = words.get(2)?;
        if !safe_prefix_word(family) || !safe_prefix_word(subcommand) {
            return None;
        }
        return Some(format!("{word} {family} {subcommand}"));
    }
    if word == "docker" {
        let subcommand = words.get(1)?;
        if !safe_prefix_word(subcommand) {
            return None;
        }
        if subcommand.eq_ignore_ascii_case("compose") {
            let nested = words.get(2)?;
            if !safe_prefix_word(nested) {
                return None;
            }
            return Some(format!("{word} {subcommand} {nested}"));
        }
        return Some(format!("{word} {subcommand}"));
    }
    if SUBCOMMAND_CLIS.contains(&word.as_str()) {
        let subcommand = words.get(1)?;
        if !safe_prefix_word(subcommand) {
            return None;
        }
        return Some(format!("{word} {subcommand}"));
    }
    Some(word)
}

#[cfg(any(test, feature = "test-support"))]
pub fn rule_matches_at(
    rule: &RuleView,
    call: &LoopCall,
    cwd: Option<&str>,
    script: Option<&ScriptCall>,
) -> bool {
    rule_matches_at_for(rule, call, cwd, script, PathStyle::Posix)
}

/// The one normalized form of a raw action path.
///
/// A POSIX raw path is trimmed once, as the daemon trims it, and then lexical:
/// the card, rule matching, rule derivation, ambiguity judgement, and lasting
/// validation all use this same value. Trimming the whole path keeps a
/// directory name that ends in a space (`"logs /x"` derives `logs `) while a
/// path that merely starts with blank space is the same as without it. A
/// Windows path is not trimmed, because trailing whitespace is an invalid
/// component. A path that is only whitespace has no comparable lexical form
/// (`None`).
#[cfg(any(test, feature = "test-support"))]
pub fn action_path(path: &str) -> Option<String> {
    action_path_for(path, PathStyle::Posix)
}

/// The target a raw action path names for this run.
///
/// With no named working directory a relative path is still relative to the
/// Bot's Workspace, as it always was. When the run named one, a relative path
/// is resolved against that recorded directory before rules, the card, or a
/// lasting scope look at it; the Space then judges the same target the daemon
/// uses. Only the action argument is a raw path; the recorded directory is read
/// as it was recorded. POSIX trims the action argument once, while Windows
/// keeps it exact.
#[cfg(any(test, feature = "test-support"))]
pub fn resolve_action_path(path: &str, cwd: Option<&str>) -> Option<String> {
    resolve_action_path_for(path, cwd, PathStyle::Posix)
}

/// The directory a lasting path rule for this action would cover.
///
/// The approval card (`lasting_scope`) and the decision's rule (`derived_rule`)
/// both use this one function, so the scope a User reads and the scope the
/// Space writes cannot drift. `None` means the path cannot become a lasting
/// scope: it is missing or empty, it is all whitespace, or it is a path with
/// `..` or all-space components.
#[cfg(any(test, feature = "test-support"))]
pub fn lasting_rule_path(arguments: &serde_json::Value) -> Option<String> {
    lasting_rule_path_at_for(arguments, None, PathStyle::Posix)
}

#[cfg(any(test, feature = "test-support"))]
pub fn lasting_rule_path_at(arguments: &serde_json::Value, cwd: Option<&str>) -> Option<String> {
    lasting_rule_path_at_for(arguments, cwd, PathStyle::Posix)
}

pub fn lasting_rule_path_at_for(
    arguments: &serde_json::Value,
    cwd: Option<&str>,
    style: PathStyle,
) -> Option<String> {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())?;
    let derived = resolve_action_path_for(path, cwd, style)?;
    if has_ambiguous_component(&derived, style) {
        return None;
    }

    Some(parent_for(&derived, style))
}

/// Compares a raw action path to a stored rule prefix.
///
/// The action path is trimmed once as the daemon does; the prefix is already
/// normalized (RuleAdd normalizes it once, and a derived prefix is built from
/// normalized components) and is compared as-is. A prefix is never trimmed
/// again, so `logs ` cannot become `logs`.
#[cfg(any(test, feature = "test-support"))]
pub fn path_matches(path: &str, prefix: &str) -> bool {
    path_matches_at_for(path, prefix, None, PathStyle::Posix)
}

pub fn path_matches_at_for(path: &str, prefix: &str, cwd: Option<&str>, style: PathStyle) -> bool {
    let Some(path) = resolve_action_path_for(path, cwd, style) else {
        return false;
    };
    path_is_within(&path, prefix, style)
}

#[cfg(any(test, feature = "test-support"))]
pub fn path_matches_at(path: &str, prefix: &str, cwd: Option<&str>) -> bool {
    path_matches_at_for(path, prefix, cwd, PathStyle::Posix)
}

/// One call as an SSH Computer's own file system reads its path.
pub struct SshJudgedCall {
    /// The call the ordinary rule logic judges. Its path is the absolute target
    /// the host reaches, or absent when the path cannot be named at all.
    pub call: LoopCall,
    /// Whether the call's path cannot be named: it carries a `..` component, it
    /// is relative and the target recorded no base directory, or the Space
    /// cannot read it as a path. Such a call matches no Allow rule, because no
    /// prefix can say where the host would put it.
    pub path_unnamed: bool,
}

/// Returns one call as an SSH Computer's own file system reads its path.
///
/// The host resolves a relative path against the target's base directory, so
/// the Space judges that same absolute target: a rule's path prefix is compared
/// with it and a lasting scope names its parent. A path the Space cannot name is
/// removed from the judged call, so no path-prefix rule covers it and it offers
/// no lasting scope; [`SshJudgedCall::path_unnamed`] then lets the approval
/// filter refuse the Allow rules that name no prefix either. A call that names
/// no path keeps its ordinary meaning.
pub fn ssh_resolved_call(call: &LoopCall, cwd: Option<&str>, style: PathStyle) -> SshJudgedCall {
    let Some(path) = call.arguments.get("path").and_then(Value::as_str) else {
        return SshJudgedCall {
            call: call.clone(),
            path_unnamed: false,
        };
    };
    let named = ssh_named_path(path, cwd, style);
    let path_unnamed = named.is_none();
    let mut judged = call.clone();
    let Some(arguments) = judged.arguments.as_object_mut() else {
        return SshJudgedCall {
            call: judged,
            path_unnamed,
        };
    };
    match named {
        Some(path) => {
            arguments.insert("path".to_owned(), Value::String(path));
        }
        None => {
            arguments.remove("path");
        }
    }
    SshJudgedCall {
        call: judged,
        path_unnamed,
    }
}

/// The absolute target an SSH host reaches for one action path.
///
/// `None` means the path cannot be named, and that is the one determination the
/// judged call and the Allow-rule filter share. The host folds a parent
/// directory before it opens the file it writes, so a `..` component can leave
/// the directory it appears to sit under; a rule prefix cannot say where such an
/// action lands, whether the path is absolute or relative. A relative path with
/// no base directory names nothing absolute either.
fn ssh_named_path(path: &str, cwd: Option<&str>, style: PathStyle) -> Option<String> {
    let path = action_path_for(path, style)?;
    if path
        .split(style.separator())
        .any(|component| component == "..")
    {
        return None;
    }
    if style.is_absolute(&path) {
        return Some(path);
    }
    let cwd = cwd?;
    let resolved = resolve_action_path_for(&path, Some(cwd), style)?;
    style.is_absolute(&resolved).then_some(resolved)
}

/// Returns whether a path prefix covers another path prefix.
///
/// A prefix covers every path under it: `/a` covers `/a/b` and itself, while
/// `.` covers every relative prefix and no absolute one. A `.` ask is the
/// relative root itself and is covered only by `.`.
pub fn path_covers_for(derived: &str, ask: &str, style: PathStyle) -> bool {
    path_is_within(ask, derived, style)
}

#[cfg(any(test, feature = "test-support"))]
pub fn path_covers(derived: &str, ask: &str) -> bool {
    path_covers_for(derived, ask, PathStyle::Posix)
}

/// Returns the parent directory of a path, as a rule stores it.
#[cfg(any(test, feature = "test-support"))]
pub fn path_parent(path: &str) -> String {
    match action_path(path) {
        Some(path) => parent_for(&path, PathStyle::Posix),
        // A path that is only spaces has no parent in the Workspace root.
        None => neha::folder::lexical(path),
    }
}

/// Returns whether a card's folder can become a lasting grant.
///
/// The folder must be exactly a folder a grant stores: a `..` climb, a
/// relative form, or a NUL cannot be recorded. A card for such a folder allows
/// the one action and offers no Always allow, matching the fail-closed rule a
/// lasting rule derivation uses.
pub fn persistable_grant_for(folder: &str, style: PathStyle) -> bool {
    neha::folder::normalize_recorded_for(folder, style).is_ok_and(|normalized| normalized == folder)
}

#[cfg(any(test, feature = "test-support"))]
pub fn persistable_grant(folder: &str) -> bool {
    persistable_grant_for(folder, PathStyle::Posix)
}

/// Returns the folder a write action needs granted, when the owner has not
/// already granted it.
///
/// The Space knows the owner's grants and the run's working directory; it does
/// not know a Local Bot's absolute Workspace path, so a relative path is only
/// judged when the run named a working directory. The daemon still enforces
/// the fence; this check decides when to ask before the action runs.
///
/// The run's working directory is a write root for that run alone, so a write
/// that lands in it asks for nothing, and a full-access Bot asks for nothing
/// either. A shell names no folder the Space could ask for: its working
/// directory is already a write root when the run named one, and without one
/// it works in a Workspace whose absolute path the Space does not know, so the
/// daemon's fence decides what a shell may write.
pub fn grant_folder_for(
    access: &neha_record::state::AccessView,
    cwd: Option<&str>,
    call: &LoopCall,
    style: PathStyle,
) -> Option<(String, String)> {
    if access.full_access {
        return None;
    }
    // The run's working directory, normalized, is a write root only when the
    // record says the User named it for this run. A directory the Space cannot
    // name stays `None`, which leaves the write to the daemon's fence.
    let root = if access.cwd_writable {
        cwd.and_then(|cwd| recorded_cwd_for(cwd, style))
    } else {
        None
    };
    let (folder, scope) = match call.tool.as_str() {
        // Only `write_file` writes the machine and asks for a folder.
        neha_loop::tools::WRITE_FILE => {
            let path = call.arguments.get("path").and_then(Value::as_str)?;
            let target = if style.is_absolute(path) {
                action_path_for(path, style)?
            } else {
                let root = root.as_ref()?;
                action_path_for(
                    &format!(
                        "{}{}{path}",
                        root.trim_end_matches(style.separator()),
                        style.separator()
                    ),
                    style,
                )?
            };
            if under_grants(&target, &access.grants, style)
                || root
                    .as_ref()
                    .is_some_and(|root| under_root_for(&target, root, style))
            {
                return None;
            }
            let folder = parent_for(&target, style);
            if style.is_drive_root(&folder) {
                return None;
            }
            (folder, "writes")
        }
        _ => return None,
    };
    Some((folder, scope.to_owned()))
}

/// Whether a folder the card would grant holds a denied or protected store.
///
/// A lasting answer widens the folder. When the folder holds a store the
/// machine protects, a lasting grant cannot name it without reading it, and
/// the daemon refuses such a root; the card then offers one action only.
pub fn folder_holds_denied(
    folder: &str,
    isolation: Option<&neha::computer::ReadIsolationReport>,
    style: PathStyle,
) -> bool {
    isolation.is_some_and(|isolation| {
        isolation
            .denied
            .iter()
            .any(|denied| within_root(denied, folder, style, isolation.case_insensitive))
    })
}

/// What the Space should do about a file-tool read on a granted machine.
#[derive(Clone, Debug, PartialEq)]
pub enum ReadDecision {
    /// The machine already lets the Bot read that path.
    Allowed,
    /// The path is the Computer's own configuration or a user-sensitive
    /// store: it is refused here, with no card that could allow it.
    Refused(String),
    /// The User is asked. `folder` names the directory the card is about, and
    /// `lasting` is the read-only grant an "Always allow" would record.
    Ask {
        folder: String,
        lasting: Option<ApprovalScope>,
    },
}

/// The inputs one read decision reads.
pub struct ReadTarget<'a> {
    pub access: &'a neha_record::state::AccessView,
    pub cwd: Option<&'a str>,
    pub call: &'a LoopCall,
    pub style: PathStyle,
    /// The Computer Workspace root the Run pinned or the greeting reported.
    pub workspace: Option<&'a str>,
    /// The Bot's folder name under that root: its locked folder name on a
    /// daemon that manages workspaces, or its identifier on an older one.
    pub bot: &'a str,
    /// The read allowlist the Computer reported; `None` means it reads the
    /// whole machine and the Space asks nothing.
    pub isolation: Option<&'a neha::computer::ReadIsolationReport>,
}

/// Folds `..` in one normalized absolute path.
///
/// The daemon lets the operating system resolve a `..`, so the Space must do
/// the same before it judges whether a read stays inside a folder. `None`
/// means the path climbs above its root, which no allowlist can judge.
fn fold_parent(path: &str, style: PathStyle) -> Option<String> {
    let separator = style.separator();
    let rest = if style == PathStyle::Windows {
        let bytes = path.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' {
            &path[2..]
        } else if path.starts_with('\\') {
            path
        } else {
            return None;
        }
    } else {
        path
    };
    let prefix = if style == PathStyle::Windows && path.as_bytes().get(1) == Some(&b':') {
        &path[..2]
    } else {
        ""
    };
    let mut components: Vec<&str> = Vec::new();
    for component in rest.split(separator) {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            other => components.push(other),
        }
    }
    Some(format!(
        "{prefix}{separator}{}",
        components.join(&separator.to_string())
    ))
}

/// Decides whether one file-tool read needs the owner's answer.
///
/// The Space judges the path the daemon will actually resolve: an absolute
/// path as written, a relative one against the run's directory or the Bot's
/// own folder. A path inside what the machine already allows asks nothing. A
/// protected path is refused here so no card can offer it. Everything else is
/// the owner's decision: a one-time read, or a lasting read-only grant of the
/// directory that holds the file.
pub fn read_grant_for(target: ReadTarget<'_>) -> ReadDecision {
    let ReadTarget {
        access,
        cwd,
        call,
        style,
        workspace,
        bot,
        isolation,
    } = target;
    // A full-access Bot reads as the machine user; the daemon asks nothing.
    if access.full_access {
        return ReadDecision::Allowed;
    }
    // An older daemon reads the whole machine: it asks nothing either.
    let Some(isolation) = isolation else {
        return ReadDecision::Allowed;
    };
    // A machine whose file system folds ASCII case names one directory under
    // either spelling. Every comparison below follows that rule, so a
    // protected store is refused, and an allowed root covers a read, whichever
    // spelling the Model used.
    let case_insensitive = isolation.case_insensitive;
    // Only the two file reads ask. A write has its own grant card, and a
    // shell names no path the Space could judge.
    if call.tool != neha_loop::tools::READ_FILE && call.tool != neha_loop::tools::LIST_FILES {
        return ReadDecision::Allowed;
    }
    let Some(requested) = call.arguments.get("path").and_then(Value::as_str) else {
        return ReadDecision::Allowed;
    };
    // A path this Computer cannot name is the daemon's refusal, not a card.
    let Some(path) = action_path_for(requested, style) else {
        return ReadDecision::Allowed;
    };
    let recorded_cwd = cwd.and_then(|cwd| recorded_cwd_for(cwd, style));
    let bot_folder = workspace.map(|workspace| {
        lexical_for(
            &format!(
                "{}{}{bot}",
                workspace.trim_end_matches(style.separator()),
                style.separator()
            ),
            style,
        )
    });
    let joined = if style.is_absolute(&path) {
        path.clone()
    } else {
        // The daemon resolves a relative path against the run's directory when
        // it named one, and against the Bot's own folder otherwise.
        let base = match (&recorded_cwd, &bot_folder) {
            (Some(cwd), _) => cwd.clone(),
            (None, Some(folder)) => folder.clone(),
            (None, None) => return ReadDecision::Allowed,
        };
        lexical_for(
            &format!(
                "{}{}{path}",
                base.trim_end_matches(style.separator()),
                style.separator()
            ),
            style,
        )
    };
    // A `..` that climbs above the path's root cannot be judged here; the
    // daemon's own fence decides it.
    let Some(resolved) = fold_parent(&joined, style) else {
        return ReadDecision::Allowed;
    };

    // Everything the machine already lets this Bot read asks nothing.
    if under_grants_matching(&resolved, &access.grants, style, case_insensitive)
        || under_grants_matching(&resolved, &access.read_grants, style, case_insensitive)
        || bot_folder
            .as_ref()
            .is_some_and(|folder| within_root(&resolved, folder, style, case_insensitive))
        || recorded_cwd
            .as_ref()
            .is_some_and(|cwd| within_root(&resolved, cwd, style, case_insensitive))
        || isolation
            .toolchain
            .iter()
            .any(|root| within_root(&resolved, root, style, case_insensitive))
        || isolation
            .system
            .iter()
            .any(|root| within_root(&resolved, root, style, case_insensitive))
    {
        return ReadDecision::Allowed;
    }
    // The Computer's own configuration and the user-sensitive stores are
    // refused outright. A card that could allow one would be a lie: the
    // daemon refuses the read whatever the answer.
    if isolation
        .denied
        .iter()
        .any(|root| within_root(&resolved, root, style, case_insensitive))
    {
        // The daemon's file tools answer a hidden, denied, or protected path
        // with this sentence. Keep it here too: the Space refuses the read
        // before writing a card, and the Run records the same refusal the
        // daemon would have given.
        return ReadDecision::Refused(format!(
            "the path is hidden from this Computer: {requested}"
        ));
    }

    // The card names the directory the Bot wants to read: the listed folder
    // itself, or the folder that holds the file it reads.
    let folder = if call.tool == neha_loop::tools::LIST_FILES {
        resolved
    } else {
        parent_for(&resolved, style)
    };
    let lasting = (persistable_grant_for(&folder, style)
        && !style.is_drive_root(&folder)
        && !folder_holds_denied(&folder, Some(isolation), style))
    .then_some(ApprovalScope::ReadGrant {
        folder: folder.clone(),
    });

    ReadDecision::Ask { folder, lasting }
}

#[cfg(any(test, feature = "test-support"))]
pub fn grant_folder(
    access: &neha_record::state::AccessView,
    cwd: Option<&str>,
    call: &LoopCall,
) -> Option<(String, String)> {
    grant_folder_for(access, cwd, call, PathStyle::Posix)
}

/// Returns whether a normalized path lies inside one root folder.
///
/// The root itself is a writable place, and a path under it is too. The root
/// of the filesystem covers every absolute path.
pub fn under_root_for(path: &str, root: &str, style: PathStyle) -> bool {
    path_is_within(path, root, style)
}

#[cfg(any(test, feature = "test-support"))]
pub fn under_root(path: &str, root: &str) -> bool {
    under_root_for(path, root, PathStyle::Posix)
}

/// Returns whether a normalized path lies in one of the granted folders.
fn under_grants(path: &str, grants: &[String], style: PathStyle) -> bool {
    grants
        .iter()
        .any(|grant| under_root_for(path, grant, style))
}

/// Returns whether a path lies in one root, folding ASCII case when the
/// machine's file system does.
fn within_root(path: &str, root: &str, style: PathStyle, case_insensitive: bool) -> bool {
    if case_insensitive && style == PathStyle::Posix {
        path_is_within(
            &path.to_ascii_lowercase(),
            &root.to_ascii_lowercase(),
            style,
        )
    } else {
        path_is_within(path, root, style)
    }
}

/// The [`within_root`] rule over a list of granted folders.
fn under_grants_matching(
    path: &str,
    grants: &[String],
    style: PathStyle,
    case_insensitive: bool,
) -> bool {
    grants
        .iter()
        .any(|grant| within_root(path, grant, style, case_insensitive))
}

#[cfg(test)]
mod proptests;

#[cfg(test)]
mod tests {
    use neha::folder::PathStyle;
    use neha::id::Id;
    use neha::record::RuleEffect;
    use neha::seq::Seq;
    use neha_loop::RecordedCall as LoopCall;
    use serde_json::json;

    use neha_record::state::RuleView;

    use super::{
        DerivedRule, ambiguous_rule_at, ambiguous_ssh_shell, derived_rule, lasting_scope_at,
        mcp_tool_is_read_only, recorded_derived_rule, rule_covers, rule_covers_for_target,
        rule_matches, rule_matches_at_for, rule_matches_at_for_target,
    };

    fn call(tool: &str, arguments: serde_json::Value) -> LoopCall {
        LoopCall {
            tool: tool.to_owned(),
            arguments,
            ..LoopCall::default()
        }
    }

    fn ask(tool: &str, command_prefix: Option<&str>, path_prefix: Option<&str>) -> RuleView {
        RuleView {
            rule: Id::new(),
            bot: Id::new(),
            user: Id::new(),
            effect: RuleEffect::Ask,
            tool: tool.to_owned(),
            command_prefix: command_prefix.map(ToOwned::to_owned),
            path_prefix: path_prefix.map(ToOwned::to_owned),
            server: None,
            skill: None,
            script: None,
            screen: false,
            app_computer: None,
            seq: Seq::from_i64(1).unwrap(),
            computer: None,
        }
    }

    fn derived(tool: &str, command_prefix: Option<&str>, path_prefix: Option<&str>) -> DerivedRule {
        DerivedRule {
            tool: tool.to_owned(),
            command_prefix: command_prefix.map(ToOwned::to_owned),
            path_prefix: path_prefix.map(ToOwned::to_owned),
            server: None,
            skill: None,
            script: None,
        }
    }

    fn script_rule(skill: Id, script: &str) -> DerivedRule {
        DerivedRule {
            tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: None,
            skill: Some(skill),
            script: Some(script.to_owned()),
        }
    }

    fn ask_script(skill: Id, script: &str) -> RuleView {
        RuleView {
            rule: Id::new(),
            bot: Id::new(),
            user: Id::new(),
            effect: RuleEffect::Ask,
            tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: None,
            skill: Some(skill),
            script: Some(script.to_owned()),
            screen: false,
            app_computer: None,
            seq: Seq::from_i64(1).unwrap(),
            computer: None,
        }
    }

    #[test]
    fn a_derived_rule_covers_the_asks_it_contains() {
        let covers = |tool: &str,
                      command_prefix: Option<&str>,
                      path_prefix: Option<&str>,
                      ask: &RuleView| {
            rule_covers_for_target(
                &derived(tool, command_prefix, path_prefix),
                ask,
                PathStyle::Posix,
                false,
            )
        };

        // A prefix covers a longer Ask at a word boundary. A Local or Hosted
        // equal-prefix Ask is replaced by the Always allow answer it raised;
        // SSH keeps it because its textual Ask also covers longer words.
        assert!(covers(
            "shell",
            Some("git"),
            None,
            &ask("shell", Some("git status"), None)
        ));
        assert!(covers(
            "shell",
            Some("git"),
            None,
            &ask("shell", Some("git"), None)
        ));
        assert!(!rule_covers_for_target(
            &derived("shell", Some("git"), None),
            &ask("shell", Some("git"), None),
            PathStyle::Posix,
            true
        ));
        assert!(!covers(
            "shell",
            Some("git status"),
            None,
            &ask("shell", Some("git"), None)
        ));
        // The Allow `git` no longer matches `github`, so it cannot cover it.
        assert!(!covers(
            "shell",
            Some("git"),
            None,
            &ask("shell", Some("github"), None)
        ));
        // An Ask naming an unsafe form is never covered by a safe Allow.
        assert!(!covers(
            "shell",
            Some("echo"),
            None,
            &ask("shell", Some("echo $(rm x)"), None)
        ));

        // A tool-only ask is covered only by a tool-only allow.
        assert!(!covers(
            "shell",
            Some("git"),
            None,
            &ask("shell", None, None)
        ));
        assert!(covers("shell", None, None, &ask("shell", None, None)));

        // The tool must be the same.
        assert!(!covers(
            "write_file",
            None,
            Some("."),
            &ask("read_file", None, Some("notes.txt"))
        ));

        // A path covers the paths under it, on a segment boundary.
        assert!(covers(
            "write_file",
            None,
            Some("/a"),
            &ask("write_file", None, Some("/a/b"))
        ));
        assert!(covers(
            "write_file",
            None,
            Some("/a"),
            &ask("write_file", None, Some("/a"))
        ));
        assert!(!covers(
            "write_file",
            None,
            Some("/a/b"),
            &ask("write_file", None, Some("/a"))
        ));
        assert!(!covers(
            "write_file",
            None,
            Some("/a"),
            &ask("write_file", None, Some("/ab"))
        ));
        assert!(!covers(
            "write_file",
            None,
            Some("/a"),
            &ask("write_file", None, Some("a/b"))
        ));

        // The workspace root covers relative asks and no absolute one.
        assert!(covers(
            "write_file",
            None,
            Some("."),
            &ask("write_file", None, Some("notes.txt"))
        ));
        assert!(covers(
            "write_file",
            None,
            Some("."),
            &ask("write_file", None, Some("dir/file"))
        ));
        assert!(!covers(
            "write_file",
            None,
            Some("."),
            &ask("write_file", None, Some("/abs"))
        ));
        assert!(covers(
            "write_file",
            None,
            Some("/"),
            &ask("write_file", None, Some("/abs"))
        ));
        assert!(!covers(
            "write_file",
            None,
            Some("/"),
            &ask("write_file", None, Some("rel"))
        ));

        // A script's allow covers the Ask for that skill's script alone.
        let skill = Id::new();
        assert!(rule_covers(
            &script_rule(skill, "collect.sh"),
            &ask_script(skill, "collect.sh")
        ));
        assert!(!rule_covers(
            &script_rule(skill, "collect.sh"),
            &ask_script(skill, "other.sh")
        ));
        assert!(!rule_covers(
            &script_rule(skill, "collect.sh"),
            &ask(neha_loop::tools::RUN_SKILL_SCRIPT, None, None)
        ));
    }

    #[test]
    fn a_shell_prefix_matches_at_a_command_word_boundary() {
        let allow = |prefix: &str| RuleView {
            effect: RuleEffect::Allow,
            tool: neha_loop::tools::SHELL.to_owned(),
            command_prefix: Some(prefix.to_owned()),
            ..ask(neha_loop::tools::SHELL, None, None)
        };
        let matches_for = |prefix: &str, command: &str, style: PathStyle, ssh: bool| {
            rule_matches_at_for_target(
                &allow(prefix),
                &call(neha_loop::tools::SHELL, json!({"command": command})),
                None,
                None,
                style,
                ssh,
            )
        };
        let matches =
            |prefix: &str, command: &str| matches_for(prefix, command, PathStyle::Posix, false);

        // Local/Hosted and SSH share the same Allow judgment.
        for (style, ssh) in [
            (PathStyle::Posix, false),
            (PathStyle::Posix, true),
            (PathStyle::Windows, false),
            (PathStyle::Windows, true),
        ] {
            assert!(matches_for("ls", "ls", style, ssh));
            assert!(matches_for("ls", "ls /var/log", style, ssh));
            assert!(
                matches_for("ls", "  ls /var/log", style, ssh),
                "leading whitespace stays ignored"
            );
            assert!(!matches_for("ls", "lsof", style, ssh));
            assert!(!matches_for("ls", "lsblk", style, ssh));
            assert!(
                !matches_for("ls", "ls /var/log && id", style, ssh),
                "an Allow rule never covers a compound command"
            );
            assert!(!matches_for("ls", "ls; rm -rf /", style, ssh));
            assert!(!matches_for("ls", "ls || id", style, ssh));
            assert!(!matches_for("ls", "ls $(id)", style, ssh));
            assert!(!matches_for("ls", "ls `id`", style, ssh));
            assert!(!matches_for("ls", "ls > /tmp/out", style, ssh));
            assert!(!matches_for("ls", "ls < notes.txt", style, ssh));
            assert!(!matches_for("ls", "ls\nid", style, ssh));
            assert!(!matches_for("ls", "ls &", style, ssh));
            assert!(!matches_for("ls", "ls | sh", style, ssh));
            assert!(!matches_for("ls", "ls | rm -rf /", style, ssh));
        }
        assert!(matches("ls", "ls 2>&1"));
        assert!(matches("ls", "ls 2>/dev/null"));
        assert!(matches("ls", "ls 2>&1 | tail -n 20"));
        assert!(matches("ls", "ls 2>/dev/null | head -40"));
        assert!(matches("ls", "ls | head"));
        assert!(matches("ls", "ls | tail -n 20"));
        assert!(matches("ls", "ls | grep foo"));
        assert!(matches("ls", "ls | rg foo"));
        assert!(matches("ls", "ls | wc -l"));
        assert!(matches("ls", "ls | sort"));
        assert!(matches("ls", "ls | sort | head"));
        assert!(matches("cargo test", "cargo test 2>&1 | tail -n 20"));
        assert!(matches(
            "cargo test",
            "cargo test -- --nocapture 2>&1 | tail -n 20"
        ));
        assert!(!matches("cargo test", "cargo testx"));
        // Quoted operators are arguments, not separators.
        assert!(matches("ls", "ls \"a; b\""));
        assert!(matches("ls", "ls 'a && b'"));
        assert!(!matches("ls", "ls \"$(id)\""));
        assert!(matches("ls", "ls '$(id)'"));
        // Matching stays on the command as written: a rule for one path does
        // not cover a different executable that shares its basename.
        assert!(matches(
            "/usr/bin/git status",
            "/usr/bin/git status --short"
        ));
        assert!(!matches("git status", "/usr/bin/git status --short"));
        assert!(!matches("git status", "./git status"));
        // Windows command names are case-insensitive, so a lowercase derived
        // prefix covers a differently cased cmdlet.
        assert!(matches_for(
            "get-childitem",
            r"Get-ChildItem C:\Users",
            PathStyle::Windows,
            false
        ));
        // An Ask rule keeps the recorded textual-prefix meaning; broadening an
        // ask is safe and older records may contain a partial command word.
        let ask_rule = RuleView {
            effect: RuleEffect::Ask,
            tool: neha_loop::tools::SHELL.to_owned(),
            command_prefix: Some("git".to_owned()),
            ..ask(neha_loop::tools::SHELL, None, None)
        };
        assert!(rule_matches(
            &ask_rule,
            &call(neha_loop::tools::SHELL, json!({"command": "github"})),
        ));
        // An Allow "git" covers an Ask "git status" at a word boundary; an
        // equal prefix does not, because the textual Ask matches `github`.
        let status_ask = RuleView {
            effect: RuleEffect::Ask,
            tool: neha_loop::tools::SHELL.to_owned(),
            command_prefix: Some("git status".to_owned()),
            ..ask(neha_loop::tools::SHELL, None, None)
        };
        assert!(rule_covers_for_target(
            &derived("shell", Some("git"), None),
            &status_ask,
            neha::folder::PathStyle::Posix,
            true
        ));
        assert!(!rule_covers_for_target(
            &derived("shell", Some("git status"), None),
            &status_ask,
            neha::folder::PathStyle::Posix,
            true
        ));
        // A prefix that itself contains whitespace keeps its own meaning.
        assert!(matches("git status", "git status --short"));
        assert!(matches("ls ", "ls /var/log"));
    }

    #[test]
    fn a_display_summary_never_changes_rule_matching() {
        let shell_rule = ask(neha_loop::tools::SHELL, Some("git"), None);
        let without = call(neha_loop::tools::SHELL, json!({"command": "git status"}));
        let with = call(
            neha_loop::tools::SHELL,
            json!({"command": "git status", "summary": "check the working tree"}),
        );
        assert!(super::rule_matches_at_for(
            &shell_rule,
            &without,
            None,
            None,
            PathStyle::Posix
        ));
        assert!(super::rule_matches_at_for(
            &shell_rule,
            &with,
            None,
            None,
            PathStyle::Posix
        ));
        let blocked_rule = ask(neha_loop::tools::SHELL, Some("rm"), None);
        let blocked = call(
            neha_loop::tools::SHELL,
            json!({"command": "git status", "summary": "rm -rf"}),
        );
        assert!(
            !super::rule_matches_at_for(&blocked_rule, &blocked, None, None, PathStyle::Posix),
            "a summary is display text, not the command a rule judges"
        );
        let path_rule = ask(neha_loop::tools::READ_FILE, None, Some("notes"));
        let read = call(
            neha_loop::tools::READ_FILE,
            json!({"path": "notes/a.txt", "summary": "other/path"}),
        );
        assert!(super::rule_matches_at_for(
            &path_rule,
            &read,
            None,
            None,
            PathStyle::Posix
        ));
        assert!(
            neha_loop::tools::parse(neha_loop::tools::SHELL, &with.arguments.to_string()).is_ok()
        );
    }

    #[test]
    fn every_compound_shell_form_is_ambiguous_for_the_ssh_guard() {
        for command in [
            "ls /var/log && id",
            "ls; id",
            "ls\nid",
            "ls $(id)",
            "ls /var/log > /tmp/out",
            "`id`",
            "\u{00A0}ls",
            "ls\u{00A0}/var/log",
            "ls\u{2003}/var/log",
        ] {
            assert!(
                ambiguous_ssh_shell(&call(neha_loop::tools::SHELL, json!({"command": command}))),
                "{command:?} must ask on an SSH host"
            );
        }
        for command in ["ls /var/log", "git status --short"] {
            assert!(
                !ambiguous_ssh_shell(&call(neha_loop::tools::SHELL, json!({"command": command}))),
                "{command:?} is a form a prefix can judge"
            );
        }
        assert!(
            !ambiguous_ssh_shell(&call(
                neha_loop::tools::WRITE_FILE,
                json!({"command": "ls; id"})
            )),
            "only a shell call has a command form"
        );
    }

    #[test]
    fn a_server_rule_covers_only_its_own_server_and_tool() {
        let server = Id::new();
        let derived = DerivedRule {
            tool: "search".to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: Some(server),
            skill: None,
            script: None,
        };
        let mut own = ask("search", None, None);
        own.server = Some(server);
        assert!(rule_covers_for_target(
            &derived,
            &own,
            PathStyle::Posix,
            false
        ));
        // An Ask rule that names no server is wider, so an Allow for one
        // server does not remove it.
        assert!(!rule_covers_for_target(
            &derived,
            &ask("search", None, None),
            PathStyle::Posix,
            false
        ));
        // Another server's Ask is another rule.
        let mut other = ask("search", None, None);
        other.server = Some(Id::new());
        assert!(!rule_covers_for_target(
            &derived,
            &other,
            PathStyle::Posix,
            false
        ));
    }

    #[test]
    fn an_mcp_tool_name_is_read_only_only_when_nothing_names_a_write() {
        // The three naming styles the official plugins use.
        for name in [
            "list_issues",
            "get_issue",
            "search_documentation",
            "notion-search",
            "notion-fetch",
            "resolve-library-id",
            "files.read",
            "getIssueDetails",
            "API-get-page",
            "query-docs",
        ] {
            assert!(mcp_tool_is_read_only(name, None, false), "{name}");
        }
        for name in [
            "create_issue",
            "update_issue",
            "API-post-page",
            "API-patch-page",
            "API-delete-page",
            "createPullRequest",
            "sendMessage",
            "notion-create-pages",
        ] {
            assert!(!mcp_tool_is_read_only(name, None, false), "{name}");
        }
        // An unknown name declares nothing, so it is a write.
        assert!(!mcp_tool_is_read_only("frobnicate", None, false));
        assert!(mcp_tool_is_read_only("frobnicate", Some(true), false));

        // The server's declarations are read on both sides.
        assert!(mcp_tool_is_read_only("wipe", Some(true), false));
        assert!(!mcp_tool_is_read_only("list_issues", Some(false), false));
        assert!(!mcp_tool_is_read_only("list_issues", None, true));
        assert!(!mcp_tool_is_read_only("list_issues", Some(true), true));

        // A write verb vetoes even a declared read-only tool, and a compound
        // name is a write because a prefix cannot judge its second action.
        for name in [
            "delete_all_records",
            "sendMessage",
            "get_or_create_issue",
            "search_and_replace",
            "list_then_remove",
        ] {
            assert!(!mcp_tool_is_read_only(name, Some(true), false), "{name}");
        }
    }

    #[test]
    fn an_email_read_tool_name_asks_nothing_without_a_declaration() {
        // A mail server need not annotate `readOnlyHint`: reading a mailbox
        // changes nothing outside the reader, so the name alone must decide.
        for name in [
            "list_messages",
            "search_threads",
            "get_message",
            "read_email",
            "fetch_mailbox",
            // A write verb may be the object of a read, not the action.
            "get_draft",
            "get_label",
            "list_labels",
            "list_drafts",
            "search_flags",
        ] {
            assert!(mcp_tool_is_read_only(name, None, false), "{name}");
        }
    }

    #[test]
    fn an_email_write_tool_name_is_a_write_even_when_the_server_claims_read_only() {
        // Every mail action that stores, reorganizes, sends, or deletes is a
        // write whatever the server's hint says: a mislabelled tool still
        // reaches the approval card and the taint gate.
        for name in [
            "create_draft",
            "draft_reply",
            "compose_message",
            "label_message",
            "trash_message",
            "archive_thread",
            "mark_as_read",
            "move_email",
            "send_message",
            "send_draft",
            "delete_message",
            "flag_message",
            "unflag_message",
            "unlabel_message",
            "star_message",
            "unstar_message",
            "spam_message",
            "untrash_message",
        ] {
            assert!(!mcp_tool_is_read_only(name, None, false), "{name}");
            assert!(
                !mcp_tool_is_read_only(name, Some(true), false),
                "{name} is mislabelled read-only"
            );
        }
    }

    #[test]
    fn an_allow_rule_never_makes_an_ambiguous_form_ask() {
        let allow_shell = |prefix: &str| RuleView {
            effect: RuleEffect::Allow,
            tool: neha_loop::tools::SHELL.to_owned(),
            command_prefix: Some(prefix.to_owned()),
            ..ask(neha_loop::tools::SHELL, None, None)
        };
        let command = call(
            neha_loop::tools::SHELL,
            json!({"command": "git status && npm test"}),
        );
        assert!(
            !ambiguous_rule_at(
                &command,
                std::slice::from_ref(&allow_shell("git")),
                None,
                neha::folder::PathStyle::Posix,
            ),
            "an Allow rule states the action runs; no ask rule can be bypassed"
        );
        let piped = call(
            neha_loop::tools::SHELL,
            json!({"command": "cat a | grep b"}),
        );
        assert!(!ambiguous_rule_at(
            &piped,
            &[allow_shell("cat")],
            None,
            neha::folder::PathStyle::Posix,
        ));

        // The same form asks again as soon as an ask rule exists to defeat.
        let dangerous = call(
            neha_loop::tools::SHELL,
            json!({"command": "git status && rm -rf /"}),
        );
        let ask_shell = RuleView {
            effect: RuleEffect::Ask,
            tool: neha_loop::tools::SHELL.to_owned(),
            command_prefix: None,
            ..ask(neha_loop::tools::SHELL, None, None)
        };
        assert!(ambiguous_rule_at(
            &dangerous,
            &[allow_shell("git"), ask_shell],
            None,
            neha::folder::PathStyle::Posix,
        ));
        let ask_rm = RuleView {
            effect: RuleEffect::Ask,
            tool: neha_loop::tools::SHELL.to_owned(),
            command_prefix: Some("rm".to_owned()),
            ..ask(neha_loop::tools::SHELL, None, None)
        };
        assert!(ambiguous_rule_at(
            &dangerous,
            std::slice::from_ref(&ask_rm),
            None,
            neha::folder::PathStyle::Posix,
        ));
    }

    #[test]
    fn a_windows_non_ascii_path_asks_only_when_an_ask_rule_exists() {
        let allow = RuleView {
            effect: RuleEffect::Allow,
            tool: neha_loop::tools::WRITE_FILE.to_owned(),
            path_prefix: Some("docs".to_owned()),
            ..ask(neha_loop::tools::WRITE_FILE, None, None)
        };
        let report = call(neha_loop::tools::WRITE_FILE, json!({"path": "报告.md"}));
        assert!(
            !ambiguous_rule_at(
                &report,
                std::slice::from_ref(&allow),
                None,
                neha::folder::PathStyle::Windows,
            ),
            "only an Allow rule is no rule an ambiguous form could circumvent"
        );
        let ask_write = RuleView {
            effect: RuleEffect::Ask,
            tool: neha_loop::tools::WRITE_FILE.to_owned(),
            path_prefix: None,
            ..ask(neha_loop::tools::WRITE_FILE, None, None)
        };
        assert!(ambiguous_rule_at(
            &report,
            &[allow, ask_write],
            None,
            neha::folder::PathStyle::Windows,
        ));
    }
    #[test]
    fn a_shell_rule_covers_the_same_process_start_command() {
        let start = call(
            neha_loop::tools::PROCESS_START,
            serde_json::json!({"command": "git status"}),
        );
        assert!(
            super::rule_matches_at_for(
                &ask("shell", Some("git"), None),
                &start,
                None,
                None,
                PathStyle::Posix,
            ),
            "the User's shell rule judges the same managed start"
        );
        assert!(
            !super::rule_matches_at_for(
                &ask("shell", Some("npm"), None),
                &start,
                None,
                None,
                PathStyle::Posix,
            ),
            "another command's rule does not"
        );
        let allow_git = RuleView {
            effect: RuleEffect::Allow,
            tool: neha_loop::tools::SHELL.to_owned(),
            command_prefix: Some("git".to_owned()),
            ..ask(neha_loop::tools::SHELL, None, None)
        };
        assert!(
            rule_matches_at_for(&allow_git, &start, None, None, PathStyle::Posix),
            "an Allow shell rule covers the same managed start at a word boundary"
        );
        let compound = call(
            neha_loop::tools::PROCESS_START,
            serde_json::json!({"command": "git status; rm -rf /"}),
        );
        assert!(
            !rule_matches_at_for(&allow_git, &compound, None, None, PathStyle::Posix),
            "the managed start gets the same compound-form refusal"
        );
    }

    fn shell_view(tool: &str, command: &str) -> neha_record::state::ApprovalView {
        neha_record::state::ApprovalView {
            approval: Id::new(),
            run: Id::new(),
            bot: Id::new(),
            computer: Id::new(),
            chat: Id::new(),
            thread: None,
            subagent_title: None,
            acting: Id::new(),
            action: Id::new(),
            index: 0,
            step: 1,
            call: "c1".to_owned(),
            tool: tool.to_owned(),
            arguments: serde_json::json!({ "command": command }),
            summary: "run".to_owned(),
            reason: neha::record::ApprovalReason::Rule,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            grant_folder: None,
            read_grant_folder: None,
            cwd: None,
            path_style: None,
            ssh_settings: None,
            transfer_from: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            cautions: Vec::new(),
            decided: None,
            expires_at: None,
            review_reason: None,
            review_unavailable: false,
            outgoing_draft: None,
            decided_outgoing_draft: None,
            expired: false,
            handoff: false,
            seq: Seq::from_i64(2).unwrap(),
        }
    }

    #[test]
    fn an_always_allow_on_process_start_writes_a_shell_rule() {
        let mut view = shell_view(neha_loop::tools::PROCESS_START, "npm test");
        view.reason = neha::record::ApprovalReason::FirstUseLocal;
        view.decided = Some(true);
        let rule = super::derived_rule(&view, None, PathStyle::Posix).expect("a rule");
        assert_eq!(
            rule.tool,
            neha_loop::tools::SHELL,
            "the lasting answer is a shell rule, so one consent covers both tools"
        );
        assert_eq!(rule.command_prefix.as_deref(), Some("npm test"));

        // A card resumed after a restart reads its recorded scope, including a
        // managed start's scope, without re-deriving it.
        view.lasting_scope = Some(neha::record::ApprovalScope::Shell {
            prefix: "make".to_owned(),
        });
        let recorded = recorded_derived_rule(&view, PathStyle::Posix).expect("recorded rule");
        assert_eq!(recorded.tool, neha_loop::tools::SHELL);
        assert_eq!(recorded.command_prefix.as_deref(), Some("make"));

        // Without a recorded scope a managed start still offers no lasting rule.
        view.lasting_scope = None;
        assert!(recorded_derived_rule(&view, PathStyle::Posix).is_err());
    }

    #[test]
    fn shell_prefix_derivation_is_tight_and_shared_with_the_card_scope() {
        use neha::record::ApprovalScope;

        let cases: &[(&str, PathStyle, Option<&str>)] = &[
            ("git status", PathStyle::Posix, Some("git status")),
            ("git status --short", PathStyle::Posix, Some("git status")),
            ("/usr/bin/git status", PathStyle::Posix, Some("git status")),
            ("cargo test", PathStyle::Posix, Some("cargo test")),
            ("npm test", PathStyle::Posix, Some("npm test")),
            ("pnpm install", PathStyle::Posix, Some("pnpm install")),
            ("yarn build", PathStyle::Posix, Some("yarn build")),
            ("kubectl get pods", PathStyle::Posix, Some("kubectl get")),
            ("gh pr view 1", PathStyle::Posix, Some("gh pr")),
            ("docker run alpine", PathStyle::Posix, Some("docker run")),
            (
                "docker compose up -d",
                PathStyle::Posix,
                Some("docker compose up"),
            ),
            (
                "neha task list --json",
                PathStyle::Posix,
                Some("neha task list"),
            ),
            (
                "neha page show abc",
                PathStyle::Posix,
                Some("neha page show"),
            ),
            ("make all", PathStyle::Posix, Some("make")),
            ("/usr/bin/make all", PathStyle::Posix, Some("make")),
            (
                "cargo test 2>&1 | tail -n 20",
                PathStyle::Posix,
                Some("cargo test"),
            ),
            ("echo 'a; b'", PathStyle::Posix, Some("echo")),
            (
                r"C:\tools\git.exe status",
                PathStyle::Windows,
                Some("git status"),
            ),
            (
                r"Get-ChildItem C:\Users",
                PathStyle::Windows,
                Some("get-childitem"),
            ),
            ("", PathStyle::Posix, None),
            ("   ", PathStyle::Posix, None),
            ("sh -c 'echo hi'", PathStyle::Posix, None),
            ("bash script.sh", PathStyle::Posix, None),
            ("zsh", PathStyle::Posix, None),
            ("fish -c ls", PathStyle::Posix, None),
            ("cmd /c dir", PathStyle::Posix, None),
            ("powershell -Command dir", PathStyle::Posix, None),
            ("pwsh.exe -c ls", PathStyle::Windows, None),
            ("python3.12 script.py", PathStyle::Posix, None),
            ("/usr/bin/python3.12 script.py", PathStyle::Posix, None),
            ("node app.js", PathStyle::Posix, None),
            ("ruby x.rb", PathStyle::Posix, None),
            ("perl x.pl", PathStyle::Posix, None),
            ("rm -rf target", PathStyle::Posix, None),
            ("/bin/rm target", PathStyle::Posix, None),
            ("mv a b", PathStyle::Posix, None),
            ("dd if=a of=b", PathStyle::Posix, None),
            ("curl https://example.com", PathStyle::Posix, None),
            ("wget https://example.com", PathStyle::Posix, None),
            ("sudo ls", PathStyle::Posix, None),
            ("env FOO=bar ls", PathStyle::Posix, None),
            ("xargs rm", PathStyle::Posix, None),
            ("nohup make", PathStyle::Posix, None),
        ];
        for &(command, style, expected) in cases {
            let card = lasting_scope_at(
                &call(
                    neha_loop::tools::SHELL,
                    serde_json::json!({"command": command}),
                ),
                None,
                style,
            );
            let derived = derived_rule(&shell_view(neha_loop::tools::SHELL, command), None, style);
            match expected {
                Some(prefix) => {
                    assert_eq!(
                        card,
                        Some(ApprovalScope::Shell {
                            prefix: prefix.to_owned()
                        }),
                        "card scope for {command:?}"
                    );
                    let derived = derived.unwrap_or_else(|error| panic!("{command:?}: {error}"));
                    assert_eq!(derived.tool, neha_loop::tools::SHELL, "{command:?}");
                    assert_eq!(
                        derived.command_prefix.as_deref(),
                        Some(prefix),
                        "derived rule for {command:?}"
                    );
                }
                None => {
                    assert_eq!(card, None, "card scope for {command:?}");
                    assert!(derived.is_err(), "{command:?} must derive no lasting rule");
                }
            }
        }

        // The remaining refusals: wrappers the first matrix left out, leading
        // environment assignments, unsafe compound syntax, and subcommand CLIs
        // without a clean subcommand.
        for command in [
            "timeout 5 make",
            "time make",
            "npx cowsay hi",
            "exec make",
            "eval make",
            "open file",
            "start calc",
            "command rm -rf /",
            "cd /tmp",
            "export PATH=/tmp",
            "FOO=bar git status",
            "FOO=1 make",
            "git status; rm -rf /",
            "git status && rm x",
            "git status || true",
            "git status $(rm x)",
            "git status `whoami`",
            "git status > out",
            "git status < in",
            "git status | sh",
            "git status | rm x",
            "git status\nrm x",
            "git",
            "git -C /repo status",
            "git --version",
            "npm --prefix /tmp test",
            "docker compose",
            "docker compose -f x up",
            "neha",
            "neha task",
            "neha --help",
            "neha task --bad",
            "$CMD foo",
            "! git status",
        ] {
            let style = PathStyle::Posix;
            assert_eq!(
                lasting_scope_at(
                    &call(
                        neha_loop::tools::SHELL,
                        serde_json::json!({"command": command})
                    ),
                    None,
                    style,
                ),
                None,
                "{command:?} must offer no lasting scope"
            );
            assert!(
                derived_rule(&shell_view(neha_loop::tools::SHELL, command), None, style).is_err(),
                "{command:?} must derive no lasting rule"
            );
        }

        // PROCESS_START shares the same prefix and persists as a shell rule.
        let start = call(
            neha_loop::tools::PROCESS_START,
            serde_json::json!({"command": "git status"}),
        );
        assert_eq!(
            lasting_scope_at(&start, None, PathStyle::Posix),
            Some(ApprovalScope::Shell {
                prefix: "git status".to_owned()
            })
        );
        let derived = derived_rule(
            &shell_view(neha_loop::tools::PROCESS_START, "git status"),
            None,
            PathStyle::Posix,
        )
        .expect("a managed start derives a rule");
        assert_eq!(derived.tool, neha_loop::tools::SHELL);
        assert_eq!(derived.command_prefix.as_deref(), Some("git status"));
    }
}

#[cfg(test)]
mod read_tests {
    use neha::folder::PathStyle;
    use neha::record::ApprovalScope;
    use neha_loop::RecordedCall as LoopCall;
    use serde_json::json;

    use neha_record::state::AccessView;

    use super::{ReadDecision, ReadTarget, read_grant_for};

    fn access() -> AccessView {
        AccessView {
            full_access: false,
            grants: Vec::new(),
            read_grants: Vec::new(),
            cwd_writable: true,
            computers: Vec::new(),
        }
    }

    fn report() -> neha::computer::ReadIsolationReport {
        neha::computer::ReadIsolationReport {
            workspace: Some("/home/ada/Neha".to_owned()),
            home: Some("/home/ada".to_owned()),
            toolchain: vec!["/home/ada/.rustup/toolchains".to_owned()],
            system: vec!["/usr".to_owned(), "/etc".to_owned()],
            denied: vec![
                "/home/ada/.ssh".to_owned(),
                "/home/ada/.config/neha".to_owned(),
            ],
            case_insensitive: false,
        }
    }

    fn call(tool: &str, path: &str) -> LoopCall {
        LoopCall {
            tool: tool.to_owned(),
            arguments: json!({"path": path}),
            ..LoopCall::default()
        }
    }

    fn decide<'a>(
        access: &'a AccessView,
        cwd: Option<&'a str>,
        call: &'a LoopCall,
        report: &'a neha::computer::ReadIsolationReport,
    ) -> ReadDecision {
        read_grant_for(ReadTarget {
            access,
            cwd,
            call,
            style: neha::folder::PathStyle::Posix,
            workspace: report.workspace.as_deref(),
            bot: "bot-1",
            isolation: Some(report),
        })
    }

    #[test]
    fn reads_the_machine_already_allows_ask_nothing() {
        let mut access = access();
        access.grants = vec!["/data/shared".to_owned()];
        access.read_grants = vec!["/data/library".to_owned()];
        for path in [
            // The Bot's own folder, resolved from the Workspace report.
            "/home/ada/Neha/bot-1/notes.txt",
            "/data/shared/report.md",
            "/data/library/book.txt",
            "/home/ada/.rustup/toolchains/stable/bin/rustc",
            "/etc/hostname",
            "/usr/bin/env",
        ] {
            assert_eq!(
                decide(&access, None, &call("read_file", path), &report()),
                ReadDecision::Allowed,
                "{path}"
            );
        }
        // A relative path with no run directory sits in the Bot's folder.
        assert_eq!(
            decide(&access, None, &call("read_file", "notes.txt"), &report()),
            ReadDecision::Allowed
        );
        // A full-access Bot reads as the machine user.
        let mut full = access.clone();
        full.full_access = true;
        assert_eq!(
            decide(
                &full,
                None,
                &call("read_file", "/home/ada/notes.txt"),
                &report()
            ),
            ReadDecision::Allowed
        );
    }

    #[test]
    fn a_read_outside_the_allowlist_asks_for_the_folder() {
        let access = access();
        // The home holds `~/.ssh`, so the card may allow this read once but
        // cannot widen over the protected store.
        assert_eq!(
            decide(
                &access,
                None,
                &call("read_file", "/home/ada/notes.txt"),
                &report()
            ),
            ReadDecision::Ask {
                folder: "/home/ada".to_owned(),
                lasting: None,
            }
        );
        // A folder without a protected store offers the lasting read-only
        // grant.
        assert_eq!(
            decide(
                &access,
                None,
                &call("read_file", "/srv/notes.txt"),
                &report()
            ),
            ReadDecision::Ask {
                folder: "/srv".to_owned(),
                lasting: Some(ApprovalScope::ReadGrant {
                    folder: "/srv".to_owned()
                }),
            }
        );
        // Listing a folder names that folder itself, so a lasting answer
        // covers exactly what the Bot listed.
        assert_eq!(
            decide(
                &access,
                None,
                &call("list_files", "/home/ada/projects"),
                &report()
            ),
            ReadDecision::Ask {
                folder: "/home/ada/projects".to_owned(),
                lasting: Some(ApprovalScope::ReadGrant {
                    folder: "/home/ada/projects".to_owned()
                }),
            }
        );
    }

    #[test]
    fn a_relative_climb_out_of_the_bot_folder_asks() {
        // `..` from the Bot's folder reaches the Workspace, which the daemon
        // does not allow; the Space must not wave it through as "inside the
        // Bot's folder".
        assert_eq!(
            decide(
                &access(),
                None,
                &call("read_file", "../other-bot/notes.txt"),
                &report()
            ),
            ReadDecision::Ask {
                folder: "/home/ada/Neha/other-bot".to_owned(),
                lasting: Some(ApprovalScope::ReadGrant {
                    folder: "/home/ada/Neha/other-bot".to_owned()
                }),
            }
        );
    }

    #[test]
    fn a_dot_dot_that_stays_inside_the_bot_folder_is_readable() {
        assert_eq!(
            decide(
                &access(),
                None,
                &call("read_file", "sub/../notes.txt"),
                &report()
            ),
            ReadDecision::Allowed
        );
    }

    #[test]
    fn a_run_directory_is_readable() {
        let access = access();
        assert_eq!(
            decide(
                &access,
                Some("/data/project"),
                &call("read_file", "notes.txt"),
                &report()
            ),
            ReadDecision::Allowed
        );
        assert_eq!(
            decide(
                &access,
                Some("/data/project"),
                &call("read_file", "/data/other/notes.txt"),
                &report()
            ),
            ReadDecision::Ask {
                folder: "/data/other".to_owned(),
                lasting: Some(ApprovalScope::ReadGrant {
                    folder: "/data/other".to_owned()
                }),
            }
        );
    }

    #[test]
    fn a_protected_path_is_refused_without_a_card() {
        for path in [
            "/home/ada/.ssh/id_ed25519",
            "/home/ada/.config/neha/credential.json",
        ] {
            match decide(&access(), None, &call("read_file", path), &report()) {
                ReadDecision::Refused(reason) => {
                    assert!(
                        reason.contains("the path is hidden from this Computer"),
                        "{reason}"
                    );
                    assert!(reason.ends_with(path), "{reason}");
                }
                other => panic!("{path} must be refused, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_case_insensitive_machine_refuses_a_protected_store_under_any_spelling() {
        // macOS APFS names `~/.SSH` and `~/.ssh` one directory, and
        // `~/LIBRARY/Keychains` and `~/Library/Keychains` likewise. The Space
        // must refuse both before writing a card the machine would only deny.
        let mac = neha::computer::ReadIsolationReport {
            workspace: Some("/Users/ada/Neha".to_owned()),
            home: Some("/Users/ada".to_owned()),
            toolchain: vec!["/Users/ada/.rustup/toolchains".to_owned()],
            system: vec!["/usr".to_owned(), "/etc".to_owned()],
            denied: vec![
                "/Users/ada/.ssh".to_owned(),
                "/Users/ada/Library/Keychains".to_owned(),
            ],
            case_insensitive: true,
        };
        for path in [
            "/Users/ada/.SSH/id_ed25519",
            "/Users/ada/LIBRARY/Keychains/login.keychain-db",
        ] {
            match decide(&access(), None, &call("read_file", path), &mac) {
                ReadDecision::Refused(reason) => {
                    assert!(reason.ends_with(path), "{reason}");
                }
                other => panic!("{path} must be refused, got {other:?}"),
            }
        }
        // A case-sensitive machine keeps the spellings apart: the same read
        // asks for the folder instead of being refused outright.
        let linux = neha::computer::ReadIsolationReport {
            case_insensitive: false,
            ..mac.clone()
        };
        assert!(matches!(
            decide(
                &access(),
                None,
                &call("read_file", "/Users/ada/.SSH/id_ed25519"),
                &linux
            ),
            ReadDecision::Ask { .. }
        ));
        // A grant spelled in another case still covers a read on the
        // case-insensitive machine, so no spurious card is raised.
        let mut granting = access();
        granting.read_grants.push("/Users/ada/Documents".to_owned());
        assert_eq!(
            decide(
                &granting,
                None,
                &call("read_file", "/Users/ada/DOCUMENTS/notes.txt"),
                &mac
            ),
            ReadDecision::Allowed
        );
    }

    #[test]
    fn a_daemon_without_a_report_asks_nothing() {
        let access = access();
        let call = call("read_file", "/home/ada/notes.txt");
        assert_eq!(
            read_grant_for(ReadTarget {
                access: &access,
                cwd: None,
                call: &call,
                style: neha::folder::PathStyle::Posix,
                workspace: None,
                bot: "bot-1",
                isolation: None,
            }),
            ReadDecision::Allowed
        );
    }

    #[test]
    fn windows_paths_use_the_same_judgment() {
        let access = access();
        let mut report = report();
        report.workspace = Some(r"C:\Users\Ada\Neha".to_owned());
        report.home = Some(r"C:\Users\Ada".to_owned());
        report.toolchain = vec![r"C:\Users\Ada\.rustup\toolchains".to_owned()];
        report.system = vec![r"C:\Windows".to_owned()];
        report.denied = vec![r"C:\Users\Ada\.ssh".to_owned()];
        let decide = |path: &str| {
            read_grant_for(ReadTarget {
                access: &access,
                cwd: None,
                call: &call("read_file", path),
                style: neha::folder::PathStyle::Windows,
                workspace: report.workspace.as_deref(),
                bot: "bot-1",
                isolation: Some(&report),
            })
        };
        assert_eq!(
            decide(r"C:\Users\Ada\Neha\bot-1\notes.txt"),
            ReadDecision::Allowed
        );
        assert_eq!(decide(r"C:\Windows\win.ini"), ReadDecision::Allowed);
        assert_eq!(
            decide(r"C:\Users\Ada\notes.txt"),
            ReadDecision::Ask {
                folder: r"C:\Users\Ada".to_owned(),
                lasting: None,
            }
        );
        assert_eq!(
            decide(r"C:\Work\notes.txt"),
            ReadDecision::Ask {
                folder: r"C:\Work".to_owned(),
                lasting: Some(ApprovalScope::ReadGrant {
                    folder: r"C:\Work".to_owned()
                }),
            }
        );
        assert!(matches!(
            decide(r"C:\Users\Ada\.ssh\id_ed25519"),
            ReadDecision::Refused(_)
        ));
    }

    #[test]
    fn a_read_grant_scope_is_shown_with_its_folder() {
        let scope = ApprovalScope::ReadGrant {
            folder: "/home/ada/notes\n".to_owned(),
        };
        assert_eq!(
            super::display_scope(&scope),
            ApprovalScope::ReadGrant {
                folder: "/home/ada/notes\\n".to_owned()
            }
        );
    }

    #[test]
    fn a_read_only_shell_command_is_classified_conservatively() {
        for command in [
            "pwd",
            "pwd; ls -a",
            "ls -la",
            "ls -a",
            "rg foo src",
            "cat notes.txt | head -n 5",
            "git status",
            "git log --oneline -5",
            "git branch --list",
            "git branch --list -a",
            "grep -R todo src && wc -l src/lib.rs",
            "ls | sort",
            "sort -r",
            "find . -name '*.rs'",
            "grep -R 'todo' src",
            "env",
            "env FOO=bar",
            "printenv PATH",
            "date",
            "date -u",
            "printf hello",
            "printf 'hello\\n'",
        ] {
            assert!(
                super::is_read_only_shell_command(command),
                "{command} is read-only"
            );
        }
        for command in [
            "ls; rm -rf /",
            "echo hi > out.txt",
            "cat notes.txt >> notes.txt",
            "echo $(whoami)",
            "echo `whoami`",
            "find . -delete",
            "find '-delete'",
            "find \"-delete\"",
            "'rm' -rf /",
            "sudo ls",
            "rg '--pre' cat pattern",
            "ls -- /tmp",
            "fd '-x' rm",
            "tree '-o' /tmp/report.txt",
            "file '-C'",
            "date '-s2020-01-01'",
            "find . -exec rm {} ;",
            "fd -x rm",
            "fd --exec=rm",
            "fd --exec-batch=rm",
            "fd -xrm",
            "rg --pre cat pattern",
            "git branch new-branch",
            "git log --output=log.txt",
            "git diff --ext-diff",
            "git show --textconv",
            "env rm -rf /",
            "env -S'rm -rf /'",
            "env --split-string=rm -rf /",
            "date -s 2020-01-01",
            "date -s2020-01-01",
            "date --se=2020-01-01",
            "file -C",
            "file --compile",
            "tree -aoreport.txt",
            "hostname evil",
            "tree -o report.txt",
            "tree -oreport.txt",
            "tree --out=report.txt",
            "sleep 10 &",
            "echo 'unbalanced",
            "date *",
            "file *",
            "ls *.rs",
            "find . -name *.rs",
            "grep -R $PATTERN src",
            "grep -R \"$PATTERN\" src",
            "ls | sh",
            // Unicode quotes and dashes tokenize differently in PowerShell
            // and POSIX shells than ASCII knows.
            "rg “--pre=probe.cmd” x",
            "fd “-x” whoami",
            "git diff “--output=C:/tmp/a”",
            "echo 'a’ $env:USERNAME ‘b'",
            "ls –la",
            // `cmd.exe` and its fallback path.
            "find . -^d^e^l^e^t^e",
            "echo %PATH%",
            // `printf -v` rewrites shell variables in bash and other shells.
            "printf -v PATH /tmp/evil; ls",
            "printf -v HOME /tmp/evil; git status",
            // Option checks on commands that can still write or run a program.
            "git status --help",
            "git branch --list -D main",
            "git branch --list -d old",
            "git branch --list -m old new",
            "git branch --list -M old new",
            "git branch --list -c old new",
            "git branch --list -C old new",
            "git branch --list -f main",
            "git branch --list -u origin/main",
            "git branch --list -aD main",
            "sort -o out.txt",
            "sort -oout.txt",
            "sort --output=out.txt",
            "date 010100002026",
            "",
        ] {
            assert!(
                !super::is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
    }

    #[test]
    fn a_read_only_shell_command_allows_posix_stderr_home_find_groups_and_command_lookup() {
        for command in [
            "whoami; hostname; echo ---; ls -a ~ 2>/dev/null | head -40; echo ---; ls -a ~/.config 2>/dev/null; echo ---; find ~ -maxdepth 4 \\( -iname \"*mail*\" -o -iname \"*imap*\" -o -iname \"*smtp*\" -o -iname \"*thunderbird*\" \\) 2>/dev/null | head -30",
            "command -v himalaya 2>&1",
            "command -v himalaya",
            "command -v foo bar",
            "ls ~",
            "ls ~/dir",
            "ls 2>/dev/null | head -5",
            "ls 2>&1; pwd",
            "find . \\( -name a \\)",
        ] {
            assert!(
                super::is_read_only_shell_command(command),
                "{command:?} must stay read-only"
            );
        }
    }

    #[test]
    fn a_read_only_shell_command_refuses_unsafe_redirect_home_find_and_command_forms() {
        for command in [
            "ls > /tmp/out",
            "ls 2>/tmp/err",
            "ls 2>>/dev/null",
            "ls 1>/dev/null",
            "ls 2>&1>file",
            "ls 2>/dev/null>out",
            "ls x2>/dev/null",
            "ls 2>/dev/nullx",
            "echo \"2>/dev/null\"",
            "echo '2>/dev/null'",
            "ls 2>/dev/null &",
            "ls 2>/dev/null&",
            "ls 2>&1&",
            "ls 2>/dev/null; rm -rf /",
            "2>/dev/null",
            "ls ~root",
            "ls foo~bar",
            "ls ~/foo~bar",
            "find . -delete",
            "find . -exec rm {} +",
            "(ls)",
            "echo $(whoami)",
            "find . \\( -name a \\) -delete",
            "find . \\( -name a \\) -exec rm {} +",
            "ls \\(",
            "sh -c 'find . \\( -name a \\)'",
            "command rm -rf /",
            "command -v",
            "command -v -p ls",
            "command -v ls -x",
        ] {
            assert!(
                !super::is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
        for command in [
            "ls 2>/dev/null",
            "ls 2>&1",
            "ls ~",
            "ls ~/.config",
            "find . \\( -name a \\)",
        ] {
            assert!(
                !super::is_read_only_shell_command_for(command, PathStyle::Windows),
                "{command:?} must not classify as read-only on Windows"
            );
        }
    }

    #[test]
    fn a_read_only_shell_command_refuses_powershell_and_windows_bypasses() {
        // PowerShell folds an unquoted comma into separate array elements and
        // splats an unquoted `@`; the same text would look like one harmless
        // quoted word to an ASCII splitter.
        for command in [
            r#"rg "a","--pre=evil.cmd" x"#,
            r#"fd "a","-x","calc.exe""#,
            r#"git diff "a","--output=C:/evil.txt""#,
            r#"git branch --list "a","-D","main""#,
            r#"env "a=1","calc.exe""#,
            "rg @args x",
            "fd @paths",
            "env @args",
            "date @args",
        ] {
            assert!(
                !super::is_read_only_shell_command_for(command, PathStyle::Posix),
                "POSIX and PowerShell both must refuse {command:?}"
            );
            assert!(
                !super::is_read_only_shell_command_for(command, PathStyle::Windows),
                "Windows must refuse {command:?}"
            );
        }

        // `cmd.exe` does not treat `'` as quoting, so the ASCII single-quoted
        // words PowerShell's own read-only commands do not need are refused.
        for command in [
            "rg 'a --pre=evil.cmd b' x",
            "fd 'a -x calc.exe b'",
            "find . 'a -delete b'",
            "grep 'foo' src",
            "find . -name '*.rs'",
        ] {
            assert!(
                !super::is_read_only_shell_command_for(command, PathStyle::Windows),
                "Windows must refuse the single-quoted form {command:?}"
            );
        }
        // POSIX shells still read the same normal quoting as one literal word.
        for command in [
            "grep -R 'todo' src",
            "find . -name '*.rs'",
            "printf 'hello\\n'",
        ] {
            assert!(
                super::is_read_only_shell_command_for(command, PathStyle::Posix),
                "POSIX quoting stays read-only for {command:?}"
            );
        }
        // A plain Windows read-only pipeline without single quotes still passes.
        assert!(super::is_read_only_shell_command_for(
            r#"rg "a,b" src"#,
            PathStyle::Windows
        ));
    }

    #[test]
    fn windows_backslashes_are_path_separators_not_escapes() {
        // A Windows backslash is a literal path separator, not the POSIX
        // escape that would fold a space into the preceding word and hide the
        // flag or command that follows.
        for command in [
            r"fd .\ -x calc.exe",
            r"find .\ -delete",
            r"rg foo\ --pre=calc.exe .",
            r"env a=b\ calc.exe",
            r"Get-ChildItem C:\Users\ -OutFile out.txt",
            r#"fd "a\" -x calc.exe \"""#,
            r#"fd "a \" " -x calc.exe ""#,
            r#"fd "a\" " -x calc.exe ""#,
            r#"rg "a \" " --pre=calc.exe . ""#,
            r#"find "a \" " -delete ""#,
            r#"git status "a \" " --output=pwn ""#,
            r#"neha page show "a\"" --out=pwn ""#,
            r#"fd "a"" -x calc.exe ""b""#,
            r#"rg "a"" --pre=calc.exe . ""b""#,
            r#"find "a"" -delete ""b""#,
            r#"git diff "a"" --output=pwn ""b""#,
            r#"sort "a"" /o out.txt ""b""#,
            r#"neha page show "a"" --out=pwn ""b""#,
            "neha page show /foo",
            "sort /o out.txt",
            "sort /O out.txt",
            r"Get-ChildItem C:\Users\ -OutVariable leaked",
            r"Get-ChildItem C:\Users\ -Wait",
            r"cat notes.txt -OutVariable leaked",
            r"pwd -Wait",
            "where notes.txt",
            "WHERE notes.txt",
        ] {
            assert!(
                !super::is_read_only_shell_command_for(command, PathStyle::Windows),
                "Windows must refuse {command:?}"
            );
        }
        for command in [
            r#"Get-ChildItem "C:\Users\""#,
            r"Get-ChildItem C:\Users\",
            r#"cd "C:\Users\" && dir"#,
            r#"cd "C:\Users\" && ls"#,
            r#"ls "C:\Program Files\""#,
            r"ls C:\Users -Name",
            r"dir C:\Users",
        ] {
            assert!(
                super::is_read_only_shell_command_for(command, PathStyle::Windows),
                "Windows must allow the trailing-backslash path in {command:?}"
            );
        }
        // POSIX behavior is unchanged: an unquoted backslash still makes the
        // pipeline ambiguous and fails closed.
        for command in [
            r"fd .\ -x calc.exe",
            r"find .\ -delete",
            r"rg foo\ --pre=calc.exe .",
            r"env a=b\ calc.exe",
            r"Get-ChildItem C:\Users\ -OutFile out.txt",
            r#"fd "a\" -x calc.exe \"""#,
            r#"Get-ChildItem "C:\Users\""#,
        ] {
            assert!(
                !super::is_read_only_shell_command(command),
                "POSIX keeps refusing {command:?}"
            );
        }
    }

    #[test]
    fn a_read_only_shell_command_refuses_unicode_quotes_dashes_and_controls() {
        // PowerShell treats the Unicode quotation marks as quotes and POSIX
        // shells treat the Unicode dashes as option prefixes, so every
        // character that changes the words the classifier and the shell parse
        // fails closed.
        for quote in [
            '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}', '\u{201C}', '\u{201D}', '\u{201E}',
            '\u{201F}', '\u{2032}', '\u{2033}', '\u{2034}', '\u{2035}', '\u{2036}', '\u{2037}',
            '\u{2039}', '\u{203A}', '\u{00AB}', '\u{00BB}', '\u{FF02}', '\u{FF07}', '\u{300C}',
            '\u{300D}', '\u{300E}', '\u{300F}',
        ] {
            let command = format!("echo {quote}hi{quote}");
            assert!(
                !super::is_read_only_shell_command(&command),
                "{quote:?} must not classify as read-only"
            );
        }
        for dash in [
            '\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}',
            '\u{FE58}', '\u{FE63}', '\u{FF0D}',
        ] {
            let command = format!("ls {dash}la");
            assert!(
                !super::is_read_only_shell_command(&command),
                "{dash:?} must not classify as read-only"
            );
        }
        for space in [
            '\u{0081}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2003}', '\u{2028}', '\u{2029}',
            '\u{202F}', '\u{205F}', '\u{3000}',
        ] {
            for command in [format!("ls{space}la"), format!("ls {space}la")] {
                assert!(
                    !super::is_read_only_shell_command(&command),
                    "{space:?} in {command:?} must not classify as read-only"
                );
            }
        }
    }

    #[test]
    fn a_system_inspection_pipeline_is_read_only_and_carries_no_caution() {
        // The inspection a Bot runs once it is bound to a computer; `echo
        // '---'` separates the sections.
        let inspection = "uptime; echo '---'; nproc; echo '---'; free -h; echo '---'; df -h; echo '---'; uname -a";
        assert!(super::is_read_only_shell_command_for(
            inspection,
            PathStyle::Posix
        ));
        assert_eq!(
            super::cautions_for_call(neha_loop::tools::SHELL, &json!({"command": inspection})),
            Vec::new(),
            "the inspection changes nothing, so it carries no caution"
        );
        // The same pipeline with a redirection, a substitution, or a command
        // outside the list stays a mutation and keeps the caution.
        for command in [
            format!("{inspection} > report.txt"),
            "uptime; echo $(nproc)".to_owned(),
            "uptime; nproc; curl https://example.com".to_owned(),
            "df -h; mkfs.ext4 /dev/sda1".to_owned(),
        ] {
            assert!(
                !super::is_read_only_shell_command(&command),
                "{command:?} must not classify as read-only"
            );
            assert_eq!(
                super::cautions_for_call(
                    neha_loop::tools::SHELL,
                    &json!({"command": command.as_str()})
                ),
                vec![super::Caution::NotUndoable],
                "{command:?} keeps the caution"
            );
        }
    }

    #[test]
    fn system_observation_commands_pass_only_observe_only_options() {
        for command in [
            "uptime",
            "uptime -p",
            "uptime --since",
            "nproc",
            "nproc --all",
            "free",
            "free -h",
            "free -b -l -t -w",
            "df",
            "df -h",
            "df -h /",
            "df -aH -T -t ext4",
            "df --all --type=ext4",
            "du",
            "du -h -d 1",
            "du -sh --human-readable .",
            "du --max-depth=1 /var/log",
            "id",
            "id -un",
            "id root",
            "lscpu",
            "lscpu -e -b",
            "lscpu --json --all",
            "lsblk",
            "lsblk -o NAME",
            "lsblk -o 'NAME,SIZE,MOUNTPOINT'",
            "lsblk -b -l -n -d",
            "lsblk --json --sort NAME",
            // `echo` prints its words, so a dash word is text, not an option.
            "echo '---'",
            "echo '--help' -n",
        ] {
            assert!(
                super::is_read_only_shell_command(command),
                "{command} is read-only"
            );
        }
        for command in [
            // `free -s` never returns and `-c` repeats with a pause between
            // prints; `--count` passes the shared long-option list on its own.
            "free -s 1",
            "free -s1",
            "free -sc 3",
            "free -c 3",
            "free --count 3",
            "free --count=3",
            "free --seconds 1 --count 2",
            // `df --sync` flushes every filesystem before reporting.
            "df --sync",
            "df -h --sync",
            // Long options outside the shared list stay refused, including
            // the ones that only read from another source.
            "lsblk --output NAME",
            "lscpu --sysroot /mnt",
            "du --files0-from=-",
            "du --exclude-from=patterns",
            "df --direct",
            "nproc --ignore 2",
            "id --user",
            // The `echo` exemption is `echo`'s alone, and a redirection or a
            // substitution through `echo` stays a mutation.
            "printf '---'",
            "ls ---",
            "echo --- > report.txt",
            "echo $(nproc)",
            "echo `nproc`",
            // A bare `--` is refused for `echo` as for every command.
            "echo --",
            "echo '--'",
            "lsblk -- /dev/sda",
        ] {
            assert!(
                !super::is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
    }

    #[test]
    fn a_read_only_shell_call_carries_no_not_undoable_caution() {
        assert!(
            super::cautions_for_call(neha_loop::tools::SHELL, &json!({"command": "pwd; ls"}))
                .is_empty(),
            "a read-only pipeline has no caution"
        );
        assert_eq!(
            super::cautions_for_call(
                neha_loop::tools::SHELL,
                &json!({"command": "rm -rf target"})
            ),
            vec![super::Caution::NotUndoable],
            "a mutating shell command keeps the caution"
        );
        assert_eq!(
            super::cautions_for_call(neha_loop::tools::SHELL, &json!({})),
            vec![super::Caution::NotUndoable],
            "a shell with no command cannot be proven read-only"
        );
        assert_eq!(
            super::cautions_for_call(
                neha_loop::tools::WRITE_FILE,
                &json!({"path": "notes.txt", "content": "x"})
            ),
            vec![super::Caution::NotUndoable],
            "a write tool keeps its caution"
        );
        assert!(
            super::cautions_for_call(neha_loop::tools::READ_FILE, &json!({"path": "notes.txt"}))
                .is_empty(),
            "a read tool carries no caution"
        );
    }

    #[test]
    fn read_only_neha_cli_lists_only_exact_read_only_subcommands() {
        for command in [
            "neha library list",
            "neha library list --json",
            "neha page list",
            "neha page list --json",
            "neha page list --bot 0195a3c4-7b1e-7000-8000-000000000001",
            "neha page show 0195a3c4-7b1e-7000-8000-000000000001",
            "neha task list",
            "neha task list --json",
            "neha board list",
            "neha board list --json",
            "neha bot list",
            "neha computer list",
            "neha automation list",
            "neha group list",
            "neha skill list",
        ] {
            assert!(
                super::is_read_only_shell_command(command),
                "{command:?} is a read-only neha subcommand"
            );
        }
        for command in [
            "neha",
            "neha library",
            "neha library pin --page 0195a3c4-7b1e-7000-8000-000000000001",
            "neha library list --bad",
            "neha file list",
            "neha file get 0195a3c4-7b1e-7000-8000-000000000001",
            "neha page save --file page.html --title Report",
            "neha page get",
            "neha page get 0195a3c4-7b1e-7000-8000-000000000001",
            "neha page get --out report.html",
            "neha page get a b",
            "neha page show",
            "neha page show 0195a3c4-7b1e-7000-8000-000000000001 extra",
            "neha page show -x",
            "neha page show --json 0195a3c4-7b1e-7000-8000-000000000001",
            "neha page list --bot",
            "neha page list --bot -x",
            "neha page list --target elsewhere",
            "neha library list --target elsewhere",
            "neha task",
            "neha task get abc",
            "neha task create",
            "neha task list --bad",
            "neha task list extra",
            "neha board delete abc",
            "neha bot list --json extra",
            "neha skill list --json x",
            "neha library list; rm -rf /",
            "neha library list > out.txt",
            "sudo neha library list",
        ] {
            assert!(
                !super::is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
    }

    #[test]
    fn read_only_shell_command_allows_multiline_cd_truthy_and_quoted_names() {
        for command in [
            "ls\npwd\ncat notes.txt",
            "ls\n\npwd",
            "ls\rpwd",
            "cd /tmp && ls -la",
            "cd \"my dir\" && pwd",
            "cd /tmp && ls && pwd",
            "ls \"作文 (1).jpg\"",
            "ls \"作文 (1).jpg\" | head",
            "ls || true",
            "echo \"a (b)\"",
            "cd /tmp && neha library list",
        ] {
            assert!(
                super::is_read_only_shell_command(command),
                "{command:?} is read-only"
            );
        }
        for command in [
            "ls\nrm -rf /",
            "ls\rrm -rf /",
            "cd /tmp; ls",
            "cd /tmp || true",
            "cd - && ls",
            "cd /tmp && rm -rf build",
            "cd /tmp && ls > out.txt",
            "cd /tmp && cd / && ls",
            "ls (foo)",
            "ls \"作文 (1).jpg\" > out.txt",
            "rm -rf / || true",
            "ls || rm -rf /",
            "ls || true > out.txt",
        ] {
            assert!(
                !super::is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
    }

    #[test]
    fn windows_powershell_directory_listings_are_read_only_with_safe_parameters() {
        for command in [
            "Get-ChildItem",
            "get-childitem -Name",
            r"Get-ChildItem C:\Users",
            r"Get-ChildItem C:\Users -Recurse -Depth 2",
            r"Get-ChildItem -Path C:\Users -File",
            r#"Get-ChildItem -Path "C:\Users" -File"#,
            r"dir C:\Users",
            r#"dir -Name "C:\Program Files""#,
            "dir",
            r"ls C:\Users",
            r"ls -Name C:\Users",
            r#"ls "C:\Users\""#,
        ] {
            assert!(
                super::is_read_only_shell_command_for(command, PathStyle::Windows),
                "{command:?} is a read-only Windows listing"
            );
        }
        for command in [
            "Get-ChildItem -OutFile out.txt",
            "Get-ChildItem /s",
            "dir /s",
            "Get-ChildItem -Path",
            "Get-ChildItem -Name:$false",
            "Get-ChildItem @args",
            r"Get-ChildItem 'C:\Users'",
            "Get-ChildItem -Recurse; rm -rf /",
            "ls -la",
            "ls -OutFile out.txt",
            "ls -OutVariable leaked",
            "ls -Wait C:\\Users",
            "where foo",
        ] {
            assert!(
                !super::is_read_only_shell_command_for(command, PathStyle::Windows),
                "{command:?} must not classify as read-only"
            );
        }
        assert!(
            !super::is_read_only_shell_command_for(r"Get-ChildItem C:\Users", PathStyle::Posix),
            "a PowerShell cmdlet is not a POSIX read-only command"
        );
    }

    #[test]
    fn windows_powershell_read_only_cmdlets_accept_only_safe_parameters() {
        for command in [
            r"Get-Content C:\Users\Ada\notes.txt",
            r#"get-content -Path "C:\Users\Ada\notes.txt" -TotalCount 10"#,
            r#"Get-Content -LiteralPath "C:\Users\""#,
            r"Get-Content C:\Users\Ada\notes.txt -Raw",
            r"Get-Content -Tail 5 C:\logs\app.log",
            r"Get-Content C:\Users\Ada\notes.txt | Select-String -Pattern foo",
            r#"Select-String -Pattern "error" -Path C:\logs\app.log"#,
            r"Get-Location",
            r"Get-Location -Stack",
            r"Test-Path C:\Users",
            r#"Test-Path -LiteralPath "C:\Users\Program Files" -PathType Container"#,
            r"Get-Item C:\Users\Ada\notes.txt",
            r"Get-Item -Path C:\Users\Ada\notes.txt -Force",
            r"Measure-Object -Line -Word -Character",
            r"Get-Content C:\Users\Ada\notes.txt | Measure-Object -Line",
        ] {
            assert!(
                super::is_read_only_shell_command_for(command, PathStyle::Windows),
                "{command:?} is a read-only PowerShell cmdlet call"
            );
        }
        for command in [
            r"Get-Content -OutFile out.txt C:\Users\Ada\notes.txt",
            r"Get-Content -OutVariable captured C:\Users\Ada\notes.txt",
            r"Get-Content -Wait C:\Users\Ada\notes.txt",
            r"Get-Content -Path",
            r"Get-Content -Path -OutFile x",
            r"Get-Content /s C:\Users",
            r"Get-Content @args",
            r"Get-Content 'C:\Users\Ada\notes.txt'",
            r"Get-Content C:\Users\Ada\notes.txt; Remove-Item C:\Users\Ada\notes.txt",
            r"Get-Content C:\Users\Ada\notes.txt | Remove-Item",
            r"Get-Content C:\Users\Ada\notes.txt > out.txt",
            r"Select-String -OutVariable captured -Pattern foo C:\a.txt",
            r"Select-String -OutFile out.txt -Pattern foo C:\a.txt",
            r"Select-String -Pattern -OutFile x",
            r"Get-Location C:\Users",
            r"Get-Location -Path C:\Users",
            r"Test-Path -OutFile out.txt C:\Users",
            r"Test-Path -OutVariable captured C:\Users",
            r"Get-Item -OutFile out.txt C:\Users\Ada",
            r"Measure-Object -OutFile out.txt",
            r"Measure-Object -OutVariable captured -Line",
        ] {
            assert!(
                !super::is_read_only_shell_command_for(command, PathStyle::Windows),
                "{command:?} must not classify as read-only"
            );
        }
        for command in [
            r"Get-Content C:\Users\Ada\notes.txt",
            r"Get-Location",
            r"Test-Path C:\Users",
        ] {
            assert!(
                !super::is_read_only_shell_command_for(command, PathStyle::Posix),
                "a PowerShell cmdlet is not a POSIX read-only command: {command:?}"
            );
        }
    }

    #[test]
    fn cautions_for_call_uses_the_target_path_style() {
        let read_only = |command: &str, style: PathStyle| {
            super::cautions_for_call_for(
                neha_loop::tools::SHELL,
                &json!({ "command": command }),
                style,
            )
        };
        assert!(read_only(r"Get-ChildItem C:\Users", PathStyle::Windows).is_empty());
        assert!(read_only(r#"Get-ChildItem "C:\Users\""#, PathStyle::Windows).is_empty());
        assert!(read_only(r#"cd "C:\Users\" && dir"#, PathStyle::Windows).is_empty());
        assert_eq!(
            read_only(r"Get-ChildItem C:\Users", PathStyle::Posix),
            vec![super::Caution::NotUndoable],
            "the same word is not a POSIX read-only command"
        );
        for command in [
            r"fd .\ -x calc.exe",
            r"find .\ -delete",
            r"rg foo\ --pre=calc.exe .",
            r"env a=b\ calc.exe",
            r"Get-ChildItem C:\Users\ -OutFile out.txt",
            r#"fd "a\" -x calc.exe \"""#,
            "where notes.txt",
        ] {
            assert_eq!(
                read_only(command, PathStyle::Windows),
                vec![super::Caution::NotUndoable],
                "{command:?} must keep the NotUndoable caution on Windows"
            );
        }
        assert!(read_only("ls \"作文 (1).jpg\"", PathStyle::Posix).is_empty());
        assert!(read_only("neha library list", PathStyle::Posix).is_empty());
        assert_eq!(
            read_only("Get-ChildItem -OutFile out.txt", PathStyle::Windows),
            vec![super::Caution::NotUndoable],
            "an unknown PowerShell parameter keeps the caution"
        );
        assert_eq!(
            super::cautions_for_call(
                neha_loop::tools::SHELL,
                &json!({"command": r"Get-ChildItem C:\Users"})
            ),
            vec![super::Caution::NotUndoable],
            "the legacy wrapper judges POSIX commands"
        );
    }

    #[test]
    fn cautions_marks_not_undoable_only_for_built_in_execution_and_write_tools() {
        let expected_not_undoable = std::collections::BTreeSet::from([
            neha_loop::tools::SHELL,
            neha_loop::tools::PROCESS_START,
            neha_loop::tools::WRITE_FILE,
            neha_loop::tools::RUN_SKILL_SCRIPT,
        ]);
        for tool in neha_loop::tools::NAMES
            .iter()
            .copied()
            .chain(neha_loop::tools::SUBAGENT_NAMES.iter().copied())
            .chain(std::iter::once(neha_loop::tools::REQUEST_TAKEOVER))
        {
            let expected = if expected_not_undoable.contains(tool) {
                vec![super::Caution::NotUndoable]
            } else {
                Vec::new()
            };
            assert_eq!(super::cautions(tool), expected, "built-in tool {tool}");
        }
        // MCP tools never alias built-in tool cautions even when sharing a suffix.
        for mcp_tool in [
            "mcp__srv__shell",
            "mcp__srv__process_start",
            "mcp__srv__write_file",
            "mcp__srv__run_skill_script",
        ] {
            assert!(
                super::cautions(mcp_tool).is_empty(),
                "MCP tool {mcp_tool} must not emit built-in cautions"
            );
        }
    }
}
