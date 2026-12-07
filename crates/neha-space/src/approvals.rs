//! Approval rules, path scopes, and consent derivation.
//!
//! This module owns how lasting Rules match and decide actions, how action
//! paths become rule and grant scopes, and how a first screen consent covers
//! the screen family. Command handlers record the resulting events without
//! keeping a second copy of those rules.

use neha::folder::{PathStyle, has_safe_components, lexical_for, parent_for, path_is_within};

pub(crate) use neha::folder::action_path_for;

use neha::id::Id;
use neha::record::{ApprovalRuleEffect, ApprovalScope, Caution};
use neha_loop::tools::SCREEN_NAMES;
use neha_loop::{Decision, RecordedCall as LoopCall};
use serde_json::Value;

use crate::server::ApiError;
use crate::state::{ApprovalRuleView, ApprovalView, State};

/// Returns the rules a lasting answer to a first screen use records.
///
/// The answer covers the whole screen family, and a rule another answer
/// already wrote for the same `(Bot, acting User, tool)` is reused rather than
/// duplicated: two first-use cards both answered Always allow must leave one
/// consent per tool, or removing one answer's rules would leave the other
/// answer's duplicate covering the family. The second half of each entry is
/// the tool only for a rule the answer creates.
pub(crate) fn screen_answer_rules(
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
                    && rule.effect == ApprovalRuleEffect::Allow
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

/// Returns whether a derived allow rule covers everything one ask rule covers.
///
/// The rule's tool must match, and its prefix must cover the ask's prefix of
/// the same kind. A tool-only ask rule is covered only by a tool-only allow
/// rule, and an allow rule with a prefix never covers it.
pub(crate) fn rule_covers_for(
    derived: &DerivedRule,
    ask: &ApprovalRuleView,
    style: PathStyle,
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
        (Some(prefix), _) => ask
            .command_prefix
            .as_deref()
            .is_some_and(|ask| ask.starts_with(prefix)),
        (None, Some(prefix)) => ask
            .path_prefix
            .as_deref()
            .is_some_and(|ask| path_covers_for(prefix, ask, style)),
        (None, None) => ask.command_prefix.is_none() && ask.path_prefix.is_none(),
    }
}

#[cfg(test)]
pub(crate) fn rule_covers(derived: &DerivedRule, ask: &ApprovalRuleView) -> bool {
    rule_covers_for(derived, ask, PathStyle::Posix)
}

/// The lasting rule an "Always allow" makes from the action it answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DerivedRule {
    pub(crate) tool: String,
    pub(crate) command_prefix: Option<String>,
    pub(crate) path_prefix: Option<String>,
    pub(crate) server: Option<Id>,
    pub(crate) skill: Option<Id>,
    pub(crate) script: Option<String>,
}

/// Derives the lasting rule an "Always allow" makes from the action.
pub(crate) fn derived_rule(
    view: &ApprovalView,
    cwd: Option<&str>,
    style: PathStyle,
) -> Result<DerivedRule, ApiError> {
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
                return Err(ApiError::invalid_argument(
                    "the action names no Skill and script to make an Approval rule from",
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
        neha_loop::tools::SHELL => {
            let command = view
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let word = command.split_whitespace().next().ok_or_else(|| {
                ApiError::invalid_argument(
                    "the action has no command to make an Approval rule from",
                )
            })?;

            Ok(plain(Some(word.to_owned()), None))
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
                return Err(ApiError::invalid_argument(
                    "the action has no path to make an Approval rule from",
                ));
            }
            // The card and the rule share one computation, so the scope shown
            // is exactly the scope recorded.
            let scope = lasting_rule_path_at_for(&view.arguments, cwd, style).ok_or_else(|| {
                // A frightening path may be answered once, but it cannot
                // become a lasting scope: its parent is not meaningful.
                ApiError::invalid_argument("the action path cannot make a lasting Approval rule")
            })?;

            Ok(plain(None, Some(scope)))
        }
        _ => Ok(plain(None, None)),
    }
}

/// Rebuilds the rule a card already scoped, without resolving its raw path
/// again. The recorded scope and path style are the authority after a restart.
pub(crate) fn recorded_derived_rule(
    view: &ApprovalView,
    style: PathStyle,
) -> Result<DerivedRule, ApiError> {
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
    if matches!(
        view.tool.as_str(),
        neha_loop::tools::READ_FILE | neha_loop::tools::WRITE_FILE | neha_loop::tools::LIST_FILES
    ) {
        let path = match view.lasting_scope.as_ref() {
            Some(ApprovalScope::Root {}) => ".".to_owned(),
            Some(ApprovalScope::Files { path }) => path.clone(),
            _ => {
                return Err(ApiError::invalid_argument(
                    "the approval records no path scope to make an Approval rule from",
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
pub(crate) fn rule_specificity(rule: &ApprovalRuleView) -> (u8, usize) {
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
pub(crate) fn decisive_rule(rules: &[ApprovalRuleView]) -> Option<Decision> {
    let ask = rules
        .iter()
        .filter(|rule| rule.effect == ApprovalRuleEffect::Ask)
        .max_by_key(|rule| rule_specificity(rule));
    let allow = rules
        .iter()
        .filter(|rule| rule.effect == ApprovalRuleEffect::Allow)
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
pub(crate) fn ambiguous_rule_at(
    call: &LoopCall,
    rules: &[ApprovalRuleView],
    cwd: Option<&str>,
    style: PathStyle,
) -> bool {
    if rules.is_empty() {
        return false;
    }
    match call.tool.as_str() {
        neha_loop::tools::SHELL => call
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
            .is_some_and(|path| ambiguous_path_at_for(path, rules, cwd, style)),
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

/// Returns whether a path is ambiguous for the rules that exist.
#[cfg(test)]
pub(crate) fn ambiguous_path(path: &str, rules: &[ApprovalRuleView]) -> bool {
    ambiguous_path_at_for(path, rules, None, PathStyle::Posix)
}

pub(crate) fn ambiguous_path_at_for(
    path: &str,
    rules: &[ApprovalRuleView],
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

#[cfg(test)]
pub(crate) fn ambiguous_path_at(path: &str, rules: &[ApprovalRuleView], cwd: Option<&str>) -> bool {
    ambiguous_path_at_for(path, rules, cwd, PathStyle::Posix)
}

/// What an "Always allow" would cover, as the tests read it.
#[cfg(test)]
pub(crate) fn lasting_scope(call: &LoopCall) -> Option<ApprovalScope> {
    lasting_scope_at(call, None, PathStyle::Posix)
}

pub(crate) fn lasting_scope_at(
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
        neha_loop::tools::SHELL => {
            let command = call
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let word = command.split_whitespace().next()?;

            Some(ApprovalScope::Shell {
                prefix: word.to_owned(),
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
pub(crate) fn display_scope(scope: &ApprovalScope) -> ApprovalScope {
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
        other => other.clone(),
    }
}

/// The cautions the User reads before allowing the action.
///
/// The tools that change the machine carry the caution that the action cannot
/// be undone. Every other tool carries no caution: whether an action changes
/// sign-in or security settings, or shares data outside the Chat, is not
/// derivable from the tool alone.
pub(crate) fn cautions(tool: &str) -> Vec<Caution> {
    match tool {
        neha_loop::tools::SHELL
        | neha_loop::tools::WRITE_FILE
        | neha_loop::tools::RUN_SKILL_SCRIPT => vec![Caution::NotUndoable],
        _ => Vec::new(),
    }
}

/// The skill and script a `run_skill_script` call names.
pub(crate) fn script_fields(call: &LoopCall) -> (Option<&str>, Option<&str>) {
    script_fields_call(&call.arguments)
}

/// The skill and script a `run_skill_script` action's arguments name.
fn script_fields_call(arguments: &Value) -> (Option<&str>, Option<&str>) {
    (
        arguments.get("skill").and_then(Value::as_str),
        arguments.get("script").and_then(Value::as_str),
    )
}

impl ScriptCall {
    /// The identity the action records and a card names.
    pub(crate) fn identity(&self) -> neha_loop::ScriptIdentity {
        neha_loop::ScriptIdentity {
            skill: self.skill,
            name: self.name.clone(),
            sha256: self.sha256.clone(),
        }
    }
}

/// One script call, resolved against the skills the Bot may use.
pub(crate) struct ScriptCall {
    /// The skill's identifier, which the run and its rules name.
    pub(crate) skill: Id,
    /// The script's file name within the skill.
    pub(crate) name: String,
    /// The digest of the script's bytes, which the Computer receives.
    pub(crate) sha256: String,
}

/// Resolves a `run_skill_script` call to the skill and script it names.
///
/// A call whose skill or script the Bot cannot use never runs, so it asks
/// nobody and matches no rule; the reason becomes its failed result. The
/// lookup sees only the skills this Bot may use, so a Bot's private skill can
/// never be reached through another Bot's name.
pub(crate) fn script_call(
    state: &State,
    bot: Id,
    call: &LoopCall,
) -> Result<Option<ScriptCall>, String> {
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

/// Returns whether a lasting Approval rule covers one action.
#[cfg(test)]
pub(crate) fn rule_matches(rule: &ApprovalRuleView, call: &LoopCall) -> bool {
    rule_matches_at_for(rule, call, None, None, PathStyle::Posix)
}

pub(crate) fn rule_matches_at_for(
    rule: &ApprovalRuleView,
    call: &LoopCall,
    cwd: Option<&str>,
    script: Option<&ScriptCall>,
    style: PathStyle,
) -> bool {
    if rule.tool != call.tool || rule.server.is_some() {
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

        // A half-typed command line often starts with whitespace; the rule is
        // about the first word's prefix either way.
        return command.trim_start().starts_with(prefix.as_str());
    }
    if let Some(prefix) = &rule.path_prefix {
        let Some(path) = call.arguments.get("path").and_then(Value::as_str) else {
            return false;
        };

        return path_matches_at_for(path, prefix, cwd, style);
    }

    true
}

#[cfg(test)]
pub(crate) fn rule_matches_at(
    rule: &ApprovalRuleView,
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
#[cfg(test)]
pub(crate) fn action_path(path: &str) -> Option<String> {
    action_path_for(path, PathStyle::Posix)
}

/// Returns a recorded working directory in the form rules and cards read it.
///
/// The Space recorded the directory already normalized at the edge where the
/// User typed it, so it keeps every component, including a last component
/// that ends in a space. That raw-path normalization must not run again here:
/// trimming would resolve relative paths — and name the folder on a card —
/// against another directory than the run works in. A record this version
/// cannot read as a folder has no comparable form (`None`).
fn recorded_cwd_for(cwd: &str, style: PathStyle) -> Option<String> {
    neha::folder::normalize_recorded_for(cwd, style).ok()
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
#[cfg(test)]
pub(crate) fn resolve_action_path(path: &str, cwd: Option<&str>) -> Option<String> {
    resolve_action_path_for(path, cwd, PathStyle::Posix)
}

pub(crate) fn resolve_action_path_for(
    path: &str,
    cwd: Option<&str>,
    style: PathStyle,
) -> Option<String> {
    let path = action_path_for(path, style)?;
    if style.is_absolute(&path) {
        return Some(path);
    }
    let Some(cwd) = cwd else {
        return Some(path);
    };
    let base = recorded_cwd_for(cwd, style)?;
    Some(lexical_for(
        &format!(
            "{}{}{path}",
            base.trim_end_matches(style.separator()),
            style.separator()
        ),
        style,
    ))
}

/// The directory a lasting path rule for this action would cover.
///
/// The approval card (`lasting_scope`) and the decision's rule (`derived_rule`)
/// both use this one function, so the scope a User reads and the scope the
/// Space writes cannot drift. `None` means the path cannot become a lasting
/// scope: it is missing or empty, it is all whitespace, or it is a path with
/// `..` or all-space components.
#[cfg(test)]
pub(crate) fn lasting_rule_path(arguments: &serde_json::Value) -> Option<String> {
    lasting_rule_path_at_for(arguments, None, PathStyle::Posix)
}

#[cfg(test)]
pub(crate) fn lasting_rule_path_at(
    arguments: &serde_json::Value,
    cwd: Option<&str>,
) -> Option<String> {
    lasting_rule_path_at_for(arguments, cwd, PathStyle::Posix)
}

pub(crate) fn lasting_rule_path_at_for(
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
/// normalized (ApprovalRuleAdd normalizes it once, and a derived prefix is built from
/// normalized components) and is compared as-is. A prefix is never trimmed
/// again, so `logs ` cannot become `logs`.
#[cfg(test)]
pub(crate) fn path_matches(path: &str, prefix: &str) -> bool {
    path_matches_at_for(path, prefix, None, PathStyle::Posix)
}

pub(crate) fn path_matches_at_for(
    path: &str,
    prefix: &str,
    cwd: Option<&str>,
    style: PathStyle,
) -> bool {
    let Some(path) = resolve_action_path_for(path, cwd, style) else {
        return false;
    };
    path_is_within(&path, prefix, style)
}

#[cfg(test)]
pub(crate) fn path_matches_at(path: &str, prefix: &str, cwd: Option<&str>) -> bool {
    path_matches_at_for(path, prefix, cwd, PathStyle::Posix)
}

/// Returns whether a path prefix covers another path prefix.
///
/// A prefix covers every path under it: `/a` covers `/a/b` and itself, while
/// `.` covers every relative prefix and no absolute one. A `.` ask is the
/// relative root itself and is covered only by `.`.
pub(crate) fn path_covers_for(derived: &str, ask: &str, style: PathStyle) -> bool {
    path_is_within(ask, derived, style)
}

#[cfg(test)]
pub(crate) fn path_covers(derived: &str, ask: &str) -> bool {
    path_covers_for(derived, ask, PathStyle::Posix)
}

/// Returns the parent directory of a path, as a rule stores it.
#[cfg(test)]
pub(crate) fn path_parent(path: &str) -> String {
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
pub(crate) fn persistable_grant_for(folder: &str, style: PathStyle) -> bool {
    neha::folder::normalize_recorded_for(folder, style)
        .is_ok_and(|normalized| normalized == folder && !style.is_drive_root(&normalized))
}

#[cfg(test)]
pub(crate) fn persistable_grant(folder: &str) -> bool {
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
pub(crate) fn grant_folder_for(
    access: &crate::state::AccessView,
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

#[cfg(test)]
pub(crate) fn grant_folder(
    access: &crate::state::AccessView,
    cwd: Option<&str>,
    call: &LoopCall,
) -> Option<(String, String)> {
    grant_folder_for(access, cwd, call, PathStyle::Posix)
}

/// Returns whether a normalized path lies inside one root folder.
///
/// The root itself is a writable place, and a path under it is too. The root
/// of the filesystem covers every absolute path.
pub(crate) fn under_root_for(path: &str, root: &str, style: PathStyle) -> bool {
    path_is_within(path, root, style)
}

#[cfg(test)]
pub(crate) fn under_root(path: &str, root: &str) -> bool {
    under_root_for(path, root, PathStyle::Posix)
}

/// Returns whether a normalized path lies in one of the granted folders.
fn under_grants(path: &str, grants: &[String], style: PathStyle) -> bool {
    grants
        .iter()
        .any(|grant| under_root_for(path, grant, style))
}

/// Escapes control characters so a card cannot hide or rewrite itself.
pub(crate) fn sanitize_text(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => clean.push_str("\\n"),
            '\r' => clean.push_str("\\r"),
            '\t' => clean.push_str("\\t"),
            ch if ch.is_control() => clean.push_str(&format!("\\u{{{:04x}}}", ch as u32)),
            ch => clean.push(ch),
        }
    }

    clean
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::ApprovalRuleEffect;
    use neha::seq::Seq;

    use crate::state::ApprovalRuleView;

    use super::{DerivedRule, rule_covers};

    fn ask(
        tool: &str,
        command_prefix: Option<&str>,
        path_prefix: Option<&str>,
    ) -> ApprovalRuleView {
        ApprovalRuleView {
            rule: Id::new(),
            bot: Id::new(),
            user: Id::new(),
            effect: ApprovalRuleEffect::Ask,
            tool: tool.to_owned(),
            command_prefix: command_prefix.map(ToOwned::to_owned),
            path_prefix: path_prefix.map(ToOwned::to_owned),
            server: None,
            skill: None,
            script: None,
            screen: false,
            app_computer: None,
            seq: Seq::from_i64(1).unwrap(),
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

    fn ask_script(skill: Id, script: &str) -> ApprovalRuleView {
        ApprovalRuleView {
            rule: Id::new(),
            bot: Id::new(),
            user: Id::new(),
            effect: ApprovalRuleEffect::Ask,
            tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: None,
            skill: Some(skill),
            script: Some(script.to_owned()),
            screen: false,
            app_computer: None,
            seq: Seq::from_i64(1).unwrap(),
        }
    }

    #[test]
    fn a_derived_rule_covers_the_asks_it_contains() {
        let covers = |tool: &str,
                      command_prefix: Option<&str>,
                      path_prefix: Option<&str>,
                      ask: &ApprovalRuleView| {
            rule_covers(&derived(tool, command_prefix, path_prefix), ask)
        };

        // A command prefix covers its longer commands, not the other way.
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
        assert!(!covers(
            "shell",
            Some("git status"),
            None,
            &ask("shell", Some("git"), None)
        ));
        // Command prefixes are raw `starts_with`, so `git` covers `github`.
        assert!(covers(
            "shell",
            Some("git"),
            None,
            &ask("shell", Some("github"), None)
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
        assert!(rule_covers(&derived, &own));
        // An Ask rule that names no server is wider, so an Allow for one
        // server does not remove it.
        assert!(!rule_covers(&derived, &ask("search", None, None)));
        // Another server's Ask is another rule.
        let mut other = ask("search", None, None);
        other.server = Some(Id::new());
        assert!(!rule_covers(&derived, &other));
    }
}
