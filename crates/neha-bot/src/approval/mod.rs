//! Approval rules, path scopes, and consent derivation.
//!
//! This module owns how lasting Rules match and decide actions, how action
//! paths become rule and grant scopes, and how a first screen consent covers
//! the screen family. Command handlers record the resulting events without
//! keeping a second copy of those rules.

mod mcp;
mod path;
mod shell;

#[cfg(test)]
mod proptests;
#[cfg(test)]
mod tests;

use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::Caution;
use neha::record::{ApprovalScope, RuleEffect};
use neha_loop::tools::SCREEN_NAMES;
use neha_loop::{Decision, RecordedCall as LoopCall};
use neha_record::state::{ApprovalView, RuleView, State};
use serde_json::Value;

use crate::error::BotError;

pub use mcp::mcp_tool_is_read_only;
pub use neha::folder::action_path_for;
pub use neha_record::approval_text::{resolve_action_path_for, sanitize_text};
pub use path::{
    ReadDecision, ReadTarget, SshJudgedCall, ambiguous_path_at_for, folder_holds_denied,
    grant_folder_for, lasting_rule_path_at_for, path_covers_for, path_matches_at_for,
    persistable_grant_for, read_grant_for, ssh_resolved_call, under_root_for,
};
#[cfg(any(test, feature = "test-support"))]
pub use path::{
    action_path, ambiguous_path, ambiguous_path_at, grant_folder, lasting_rule_path,
    lasting_rule_path_at, path_covers, path_matches, path_matches_at, path_parent,
    persistable_grant, resolve_action_path, under_root,
};
pub use shell::{
    ambiguous_ssh_shell, cautions, cautions_for_call, cautions_for_call_for,
    is_read_only_shell_command, is_read_only_shell_command_for,
};

use shell::{
    allow_command_matches, allow_shell_first_stage, ambiguous_shell, command_prefix_matches,
    lasting_shell_prefix,
};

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

/// Returns whether one installed skill script declares itself read-only for
/// the exact bytes it would run.
///
/// The skill identifier, script name, and digest must all match a script
/// whose metadata explicitly declares `readOnly` without a forced ask or an
/// outgoing draft. Only a package's skill may claim the declaration: a Skill a
/// User authored is no manifest that could have described its bytes, so a
/// `readOnly` flag a record somehow carries on it never counts. An unknown
/// skill or script, a digest that differs from the installed declaration, an
/// unmarked script, or a conflicting declaration all fail closed: a manifest
/// cannot vouch for bytes it did not describe, and a same-named script is
/// never a substitute.
///
/// The answer is authoritative in one dimension: a `run_skill_script` call it
/// proves read-only counts as no external-taint mutation, exactly like a
/// read-only shell pipeline. It never relaxes the machine's own execution
/// policy, a first use, a first script run, an explicit `Ask` rule, or the
/// `alwaysAsk`/outgoing-draft gate, and it never covers another tool.
#[must_use]
pub fn skill_script_is_read_only(state: &State, script: &neha_loop::ScriptIdentity) -> bool {
    state
        .skills
        .iter()
        .find(|skill| skill.id == script.skill)
        .is_some_and(|skill| {
            skill.plugin.is_some()
                && skill.scripts.iter().any(|candidate| {
                    candidate.name == script.name
                        && candidate.sha256 == script.sha256
                        && candidate.read_only
                        && !candidate.always_ask
                        && candidate.outgoing_draft.is_none()
                })
        })
}

/// Returns whether one call carries a read-only proof, so external taint alone
/// never makes it a mutation.
///
/// Two independent proofs exist and neither covers another tool: a `shell`
/// command the classifier proves a read-only pipeline, and a
/// `run_skill_script` call whose installed manifest declares its exact bytes
/// `readOnly` through [`skill_script_is_read_only`]. This is the taint
/// dimension only. A declared script still starts a process and may write, so
/// the machine's own execution policy, a first use, a first script run, an
/// explicit `Ask` rule, and the `alwaysAsk`/outgoing-draft gate keep judging
/// the call. Like every other read, a read-only proof in the owner's watched
/// conversation follows the machine's policy rather than consulting it. An
/// unattended Run and a scheduled Run under Auto review still skip their
/// external-taint card for a confirmed read-only script, but they keep the
/// machine's `AskEvery` card and the first-run confirmation the declaration
/// never answered.
#[must_use]
pub fn call_is_read_only(
    state: &State,
    script: Option<&ScriptCall>,
    call: &LoopCall,
    style: PathStyle,
) -> bool {
    match call.tool.as_str() {
        neha_loop::tools::SHELL => call
            .arguments
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|command| is_read_only_shell_command_for(command, style)),
        neha_loop::tools::RUN_SKILL_SCRIPT => {
            script.is_some_and(|script| skill_script_is_read_only(state, &script.identity()))
        }
        _ => false,
    }
}

/// Returns the cautions for one call whose skill-script metadata the caller
/// resolved.
///
/// A built-in `run_skill_script` call for a script explicitly declared
/// read-only carries no "cannot be undone" badge. The card, its first-use or
/// `alwaysAsk`/outgoing-draft gate, the machine's policy, and the explicit
/// `Ask` rules stay as they are: only the caution wording drops. The
/// read-only declaration also excuses the call from the external-taint
/// mutation check, and that exemption is decided in the Approval plan, not
/// here. Every other call keeps [`cautions_for_call_for`]'s answer, so a
/// read-only script flag can never relax a shell, write, or MCP tool.
#[must_use]
pub fn cautions_for_call_with_script(
    tool: &str,
    arguments: &Value,
    style: PathStyle,
    script_read_only: bool,
) -> Vec<Caution> {
    if tool == neha_loop::tools::RUN_SKILL_SCRIPT && script_read_only {
        return Vec::new();
    }
    cautions_for_call_for(tool, arguments, style)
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
        | neha_loop::tools::EDIT_FILE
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

            Ok(DerivedRule {
                tool: neha_loop::tools::approval_tool(&view.tool).to_owned(),
                command_prefix: None,
                path_prefix: Some(scope),
                server: None,
                skill: None,
                script: None,
            })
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
        neha_loop::tools::READ_FILE
            | neha_loop::tools::WRITE_FILE
            | neha_loop::tools::EDIT_FILE
            | neha_loop::tools::LIST_FILES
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
            tool: neha_loop::tools::approval_tool(&view.tool).to_owned(),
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
        | neha_loop::tools::EDIT_FILE
        | neha_loop::tools::LIST_FILES => call
            .arguments
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|path| ambiguous_path_at_for(path, &ask_rules, cwd, style)),
        _ => false,
    }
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
        | neha_loop::tools::EDIT_FILE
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
        ApprovalScope::AppGrant {
            computer,
            app_id,
            app_name,
            allow_foreground,
            also_allow_local,
        } => ApprovalScope::AppGrant {
            computer: *computer,
            app_id: sanitize_text(app_id),
            app_name: sanitize_text(app_name),
            allow_foreground: *allow_foreground,
            also_allow_local: *also_allow_local,
        },
        other => other.clone(),
    }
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

#[cfg(any(test, feature = "test-support"))]
pub fn rule_matches_at(
    rule: &RuleView,
    call: &LoopCall,
    cwd: Option<&str>,
    script: Option<&ScriptCall>,
) -> bool {
    rule_matches_at_for(rule, call, cwd, script, PathStyle::Posix)
}
