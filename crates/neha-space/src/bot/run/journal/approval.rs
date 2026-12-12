//! Approval decisions for Computer actions, scripts, and screens.
//!
//! The policy reads the projection and returns what the recorder must persist.
//! MCP first-call consent, Space management, and recovery identity checks keep
//! their own entry points.

use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::{ApprovalReason, ApprovalScope, RuleEffect};
use neha_loop::{Decision, Dispatched, RecordedCall as LoopCall};

use crate::bot::approval::{
    ReadDecision, ReadTarget, ScriptCall, ambiguous_rule_at, decisive_rule, display_scope,
    grant_folder_for, lasting_scope_at, persistable_grant_for, read_grant_for, rule_matches_at_for,
    rule_specificity, script_call,
};
use crate::state::{RuleView, State};

use super::{LoopError, RunLog};

/// The card data an ordinary approval decision needs.
pub(super) struct ApprovalCard {
    pub(super) bot: Id,
    pub(super) computer: Id,
    pub(super) path_style: PathStyle,
    pub(super) chat: Id,
    pub(super) reason: ApprovalReason,
    pub(super) ambiguous: bool,
    pub(super) rule: Option<Id>,
    pub(super) lasting_scope: Option<ApprovalScope>,
    pub(super) lasting_scope_display: Option<ApprovalScope>,
    pub(super) grant_folder: Option<String>,
    pub(super) read_grant_folder: Option<String>,
    pub(super) dispatched: Dispatched,
}

/// Returns whether Minimal prompts may skip a routine card for this Run.
///
/// The low-friction answer belongs to an attended private Chat a person is
/// watching. A Group, an unattended Run, and a Board Task keep their cards.
pub(super) fn minimal_prompts_may_skip(state: &State, run: &crate::state::RunView) -> bool {
    state.attended_for_management(run)
        && state.chats.contains_key(&run.chat)
        && !state.groups.contains_key(&run.chat)
}

/// What one ordinary Computer action's approval check decided.
pub(super) enum ApprovalPlan {
    /// The action may start with the identities the decision resolved.
    Allow(Dispatched),
    /// The action cannot run, and its failed result says why.
    Refuse(String),
    /// The action waits for the User; the recorder writes the card. Boxed so
    /// the plan does not carry the card's fields through every action.
    Wait(Box<ApprovalCard>),
}

/// Decides one ordinary Computer, script, or screen action from the projection.
pub(super) fn plan_approval(
    state: &State,
    log: &RunLog<'_>,
    call: &LoopCall,
) -> Result<ApprovalPlan, LoopError> {
    // A denied call never asks again in the same Run: repeating it is refused
    // outright, so a Model cannot turn one denial into a loop of cards.
    if state.was_denied_in_run(log.run, &call.tool, call.server, &call.arguments) {
        return Ok(ApprovalPlan::Refuse(
            "You already tried this action and the user denied it. Do not retry it.".to_owned(),
        ));
    }
    let run = state
        .runs
        .get(&log.run)
        .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?
        .clone();
    let bot = state
        .bots
        .get(&run.bot)
        .ok_or_else(|| LoopError::Record("the Bot is gone".to_owned()))?
        .clone();
    // The Run keeps the Computer it began on, and one action may name another
    // Computer the owner granted. The target is resolved once here and travels
    // with every decision this call makes.
    let home = crate::bot::computer_access::home_computer(&run, &bot);
    let computer = match crate::bot::computer_access::resolve_tool_target(
        state,
        &run,
        &bot,
        &call.arguments,
    ) {
        Ok(computer) => computer,
        Err(reason) => return Ok(ApprovalPlan::Refuse(reason)),
    };
    let granted =
        match crate::bot::computer_access::resolve_run_computer_use(state, &run, &bot, computer) {
            Ok(crate::bot::computer_access::ComputerUseKind::Granted) => true,
            Ok(crate::bot::computer_access::ComputerUseKind::Home) => false,
            Err(error) => {
                return Ok(ApprovalPlan::Refuse(error.message().to_owned()));
            }
        };
    let access = run
        .access
        .as_ref()
        .map(|access| access.scoped(home, computer))
        .unwrap_or_default();
    // A Worker that is draining the target Computer must not receive a new
    // action, even when a different Computer hosts the Run.
    if let Some(worker) = log.plane.worker_runtime.as_ref()
        && let Some(reason) = worker.draining_reason(computer)
    {
        return Ok(ApprovalPlan::Refuse(reason));
    }
    // A file copy is checked at both ends before its card: a card that cannot
    // run because the source is unreadable or the destination unwritable must
    // not ask the User to approve it.
    if call.tool == neha_loop::tools::TRANSFER_FILE
        && let Some(reason) = transfer_precheck(state, log, &run, &bot, home, computer, call)
    {
        return Ok(ApprovalPlan::Refuse(reason));
    }
    let computer_view = state
        .computers
        .get(&computer)
        .cloned()
        .ok_or_else(|| LoopError::Record("the run has no Computer".to_owned()))?;
    // A granted Local Computer that is offline answers before a card: an
    // answer could not run, and the Model must say so instead of asking the
    // User to approve a command the machine will never see. An SSH Computer
    // is never offline in that sense: the Space dials it when the action runs,
    // and a host that cannot answer fails the action instead of the Card.
    if computer != home && computer_view.kind == "local" && !log.links().online(computer) {
        return Ok(ApprovalPlan::Refuse(format!(
            "{} is offline, so nothing can run there now",
            computer_view.name
        )));
    }
    let style = log.links().path_style(computer);
    // First-use answers belong to a Local Computer's file fence. An SSH host
    // has no fence to consent to, so its own guard below decides every action.
    let local = computer_view.kind == "local";
    let ssh = computer_view.kind == "ssh";
    // Whether this call runs or writes on an SSH Computer. Its host has no
    // fence, so every such action asks by default; a read-only host refuses it
    // outright. `read_only_refusal` is the one authority on which tools those
    // are, and the runtime repeats its refusal at dispatch.
    let ssh_guard = ssh && crate::ssh::read_only_refusal(&call.tool).is_some();
    let ssh_read_only = ssh
        && computer_view
            .ssh
            .as_ref()
            .is_some_and(|config| config.read_only);
    if ssh_read_only && ssh_guard {
        return Ok(ApprovalPlan::Refuse(format!(
            "{} is a read-only SSH Computer, so {} is refused; use read_file or list_files",
            computer_view.name, call.tool
        )));
    }
    // A Group's FirstUseLocal answer covers its own Run only, so it counts
    // beside the lasting first-use allowance and never writes one.
    let first_use = local
        && !state.first_use_allowed(bot.id, log.acting, computer)
        && !state.local_run_allowed(log.run);
    // A Local skill's script asks before its first run for the acting User. A
    // call that names no script the Bot has cannot run at all: it fails here,
    // before a card could consume a Computer's first use or a script's.
    let script = match script_call(state, bot.id, call) {
        Ok(script) => script,
        Err(reason) => return Ok(ApprovalPlan::Refuse(reason)),
    };
    let script_first = script
        .as_ref()
        .is_some_and(|script| !state.script_run_allowed(log.acting, script.skill, &script.name));
    let tool_rules: Vec<RuleView> = state
        .rules_of(bot.id)
        .into_iter()
        .filter(|rule| rule.user == log.acting && rule.tool == call.tool)
        .cloned()
        .collect();
    let matching: Vec<RuleView> = tool_rules
        .iter()
        .filter(|rule| rule_matches_at_for(rule, call, log.cwd.as_deref(), script.as_ref(), style))
        // A rule covers one Computer. A record written before this dimension
        // existed covers the Home Computer only and never a granted one.
        .filter(|rule| match rule.computer.or(rule.app_computer) {
            Some(covered) => covered == computer,
            None => computer == home,
        })
        .cloned()
        .collect();
    let app_tool = neha_loop::tools::APP_NAMES.contains(&call.tool.as_str());
    if app_tool && !log.links().offers_apps(&computer_view, log.acting) {
        return Ok(ApprovalPlan::Refuse(
            "Local app control requires the Computer owner and a ready driver".into(),
        ));
    }
    let explicit_ask = matching.iter().any(|rule| rule.effect == RuleEffect::Ask);
    // The User's global "minimal prompts" choice skips the routine first-use
    // cards only in an attended private Chat, where a person is watching the
    // Run. A Group or unattended Run keeps them: nobody there chose the next
    // action. A write-fence Grant, an explicit Ask rule, or an ambiguous form
    // stays a card in every mode: those are boundaries the mode never removes.
    // The first use of a Local Computer under full access keeps its card too:
    // no sandbox fences what the Bot would run.
    let never_ask = state.approval_mode(log.acting) == neha::record::ApprovalMode::NeverAsk
        && minimal_prompts_may_skip(state, &run);
    // A form a prefix cannot judge must not slip through the Hosted early
    // allow: a compound command can miss the prefix of an Ask rule it must
    // still respect. The ordinary rule logic below answers it.
    let ambiguous_form = ambiguous_rule_at(call, &tool_rules, log.cwd.as_deref(), style);
    // A copy between two filesystems is a cross-boundary move whatever the
    // Run read before: the User confirms which machine receives the bytes.
    let forced_transfer = call.tool == neha_loop::tools::TRANSFER_FILE;
    // A local app action runs only on the consent this run recorded, or on a
    // lasting rule the answer to that consent wrote. A rule that merely shares
    // a screen tool's name is no consent.
    let app_allowed = app_tool
        && (state.app_control_runs.contains(&(log.run, computer))
            || matching.iter().any(|r| {
                r.computer.or(r.app_computer) == Some(computer) && r.effect == RuleEffect::Allow
            }));
    let identity = script.as_ref().map(ScriptCall::identity);
    if app_allowed && !explicit_ask && !ambiguous_form {
        // An answer to this run's first app control covers the rest of the
        // run, and a lasting answer's rule covers later runs. A User's Ask
        // rule still wins over both.
        return Ok(ApprovalPlan::Allow(Dispatched {
            script: identity,
            mcp: None,
            computer: (computer != home).then_some(computer),
        }));
    }
    if !local && !ssh_guard && !explicit_ask && !ambiguous_form && !forced_transfer {
        // A Hosted Computer is an isolated sandbox, so its built-in actions
        // never ask by themselves. A User who wants to be asked writes an
        // explicit Ask rule for the tool, which still asks through the ordinary
        // rule logic below. An SSH Computer is no sandbox: its guard keeps the
        // ordinary rule logic in charge of every execution and write.
        return Ok(ApprovalPlan::Allow(Dispatched {
            script: identity,
            mcp: None,
            computer: (computer != home).then_some(computer),
        }));
    }
    let grant = grant_folder_for(&access, log.cwd.as_deref(), call, style);
    // The Space cannot know a Managed Workspace's absolute path. Without grant
    // support it therefore offers no Grant card: first-use and ordinary rule
    // approval still apply, and the daemon's real write fence decides.
    let supports_grants = log
        .links()
        .access_capabilities(computer)
        .is_some_and(|access| access.grants);
    let grant = if grant.is_some() && !supports_grants {
        None
    } else {
        grant
    };
    // A read outside what the Computer lets this Bot read asks the owner the
    // same way a write outside its grants does. The greeting's report says
    // which paths the machine already allows and which it refuses outright; a
    // daemon that reports none keeps its whole-machine reach and asks nothing.
    let read_isolation = log.links().read_isolation(computer);
    let grant_holds_denied = grant.as_ref().is_some_and(|(folder, _)| {
        crate::bot::approval::folder_holds_denied(folder, read_isolation.as_ref(), style)
    });
    let read = read_grant_for(ReadTarget {
        access: &access,
        cwd: log.cwd.as_deref(),
        call,
        style,
        workspace: read_isolation
            .as_ref()
            .and_then(|isolation| isolation.workspace.as_deref()),
        bot: &bot.id.to_string(),
        isolation: read_isolation.as_ref(),
    });
    if let ReadDecision::Refused(reason) = read {
        // No card can allow a protected path: the daemon refuses it whatever
        // the owner answers, so the Space says so and the Run continues.
        return Ok(ApprovalPlan::Refuse(reason));
    }
    let read = match read {
        ReadDecision::Ask { folder, lasting } => Some((
            folder,
            if supports_grants {
                lasting
            } else {
                // A one-time read needs no grant support: the answer resumes
                // the action with the folder as its one read root.
                None
            },
        )),
        ReadDecision::Allowed | ReadDecision::Refused(_) => None,
    };
    // An Ask rule for this skill's script asks for itself, so the answer can name
    // it and cover it; the first run asks by itself otherwise.
    let ask_rule_names_it = matching
        .iter()
        .any(|rule| rule.effect == RuleEffect::Ask && rule.skill.is_some());
    // A Run that read from outside this Computer asks once before it executes
    // or writes here, whatever rules or prompt mode would otherwise decide.
    let cross_boundary = crate::bot::computer_access::requires_cross_boundary_card(
        &call.tool,
        granted,
        local || ssh,
        crate::bot::computer_access::tainted_outside_computer(state, &run, computer),
    );
    let (reason, rule, ambiguous) = if cross_boundary {
        // A Granted SSH Computer joins the cross-boundary guard: the Run read
        // elsewhere, so this execution or write must be confirmed once before
        // it reaches the host. The pivot outranks the ordinary SSH card and
        // can never become a lasting rule.
        (ApprovalReason::CrossComputerPivot, None, false)
    } else if ssh_guard && !explicit_ask && !ambiguous_form {
        // On an SSH Computer an execution or write asks every time by itself.
        // A lasting Allow rule bound to this (Bot, acting User, Computer) is
        // the one answer that covers it; a User's Ask rule or a form the prefix
        // cannot judge keeps its ordinary card below.
        match decisive_rule(&matching) {
            Some(Decision::Wait) => {
                let rule = matching
                    .iter()
                    .filter(|rule| rule.effect == RuleEffect::Ask)
                    .max_by_key(|rule| rule_specificity(rule))
                    .map(|rule| rule.rule);
                (ApprovalReason::Rule, rule, false)
            }
            Some(Decision::Allow) => {
                return Ok(ApprovalPlan::Allow(Dispatched {
                    script: identity,
                    mcp: None,
                    computer: (computer != home).then_some(computer),
                }));
            }
            None => (ApprovalReason::SshAction, None, false),
        }
    } else if ssh_guard {
        // A User's Ask rule, or a command form no prefix can judge, still asks
        // through the ordinary rule card rather than the SSH by-default one.
        let rule = (!ambiguous_form)
            .then(|| {
                matching
                    .iter()
                    .filter(|rule| rule.effect == RuleEffect::Ask)
                    .max_by_key(|rule| rule_specificity(rule))
                    .map(|rule| rule.rule)
            })
            .flatten();
        (ApprovalReason::Rule, rule, ambiguous_form)
    } else if read.is_some() {
        (ApprovalReason::ReadGrant, None, false)
    } else if grant.is_some() {
        (ApprovalReason::Grant, None, false)
    } else if ambiguous_form && never_ask {
        // Minimal prompts would skip the first use, so the User's Ask rule
        // must raise its ordinary card before that skip. Standard mode keeps
        // its first-use card below.
        (ApprovalReason::Rule, None, true)
    } else if explicit_ask && app_tool {
        // A User's Ask rule about an app action outranks this Run's earlier
        // consent for the same app-control tool.
        let rule = matching
            .iter()
            .filter(|rule| rule.effect == RuleEffect::Ask)
            .max_by_key(|rule| rule_specificity(rule))
            .map(|rule| rule.rule);
        (ApprovalReason::Rule, rule, false)
    } else if app_tool {
        (ApprovalReason::FirstAppControl, None, false)
    } else if first_use {
        // The first use of a Local Computer always asks, whatever rules exist: a
        // lasting allow cannot cover it.
        (ApprovalReason::FirstUseLocal, None, false)
    } else if script_first && !ask_rule_names_it {
        (ApprovalReason::FirstScriptRun, None, false)
    } else if ambiguous_form {
        // After every more specific consent, a form the Ask prefix cannot
        // judge still goes to the User rather than running unasked.
        (ApprovalReason::Rule, None, true)
    } else {
        match decisive_rule(&matching) {
            Some(Decision::Wait) => {
                let rule = matching
                    .iter()
                    .filter(|rule| rule.effect == RuleEffect::Ask)
                    .max_by_key(|rule| rule_specificity(rule))
                    .map(|rule| rule.rule);
                (ApprovalReason::Rule, rule, false)
            }
            Some(Decision::Allow) | None => {
                return Ok(ApprovalPlan::Allow(Dispatched {
                    script: identity,
                    mcp: None,
                    computer: (computer != home).then_some(computer),
                }));
            }
        }
    };
    if never_ask
        && !explicit_ask
        && !ambiguous_form
        // Minimal prompts skip routine first-use cards only. An SSH Computer
        // is no sandbox, so every execution and write on it keeps its card.
        && !matches!(reason, ApprovalReason::SshAction)
        && grant.is_none()
        && read.is_none()
        && match reason {
            // Routine inside the file sandbox, unless the Bot may write
            // anywhere: then nothing fences the first command or script.
            ApprovalReason::FirstUseLocal | ApprovalReason::FirstScriptRun => !access.full_access,
            // App control drives a desktop app outside the file sandbox, so no
            // mode skips its first confirmation.
            _ => false,
        }
    {
        return Ok(ApprovalPlan::Allow(Dispatched {
            script: identity,
            mcp: None,
            computer: (computer != home).then_some(computer),
        }));
    }
    let lasting_scope = match reason {
        ApprovalReason::Rule => lasting_scope_at(call, log.cwd.as_deref(), style),
        ApprovalReason::ReadGrant => {
            // Only the machine's owner widens what every later run may read;
            // another User's first use allows this one read.
            if first_use && log.acting != computer_view.owner {
                None
            } else {
                read.as_ref().and_then(|(_, lasting)| lasting.clone())
            }
        }
        ApprovalReason::Grant => {
            if first_use && log.acting != computer_view.owner {
                // Another User's first use of the owner's machine asks; that
                // answer allows this one action, and only the owner may widen
                // the machine's file access.
                None
            } else {
                grant
                    .as_ref()
                    .filter(|(folder, _)| {
                        persistable_grant_for(folder, style) && !grant_holds_denied
                    })
                    .map(|(folder, _)| ApprovalScope::Grant {
                        folder: folder.clone(),
                    })
            }
        }
        ApprovalReason::FirstUseLocal => {
            // The machine owner may answer "all my Bots on this Computer";
            // another User only allows this one action.
            (log.acting == computer_view.owner).then_some(ApprovalScope::LocalComputer { computer })
        }
        ApprovalReason::FirstScreenUse => Some(ApprovalScope::Screen {}),
        ApprovalReason::FirstAppControl => Some(ApprovalScope::AppControl { computer }),
        ApprovalReason::FirstScriptRun => lasting_scope_at(call, log.cwd.as_deref(), style),
        ApprovalReason::FirstMcpCall => None,
        ApprovalReason::SpaceManagement => None,
        ApprovalReason::Review => None,
        // An Always allow on an SSH Computer writes a rule bound to this Bot,
        // this acting User, and this Computer, so the tool scope is the
        // machine-bound range it persists.
        ApprovalReason::SshAction => lasting_scope_at(call, log.cwd.as_deref(), style),
        // The cross-boundary ask is a one-time confirmation for this Run and
        // never becomes a lasting rule.
        ApprovalReason::CrossComputerPivot => None,
    };

    let lasting_scope_display = lasting_scope.as_ref().map(display_scope);
    Ok(ApprovalPlan::Wait(Box::new(ApprovalCard {
        bot: bot.id,
        computer,
        path_style: style,
        chat: run.chat,
        reason,
        ambiguous,
        rule,
        lasting_scope,
        lasting_scope_display,
        grant_folder: grant.map(|(folder, _)| folder),
        read_grant_folder: read.map(|(folder, _)| folder),
        dispatched: Dispatched {
            script: identity,
            mcp: None,
            computer: (computer != home).then_some(computer),
        },
    })))
}

/// Refuses a `transfer_file` whose two ends the Run may not touch now.
///
/// The check runs before the card so an Allow once cannot land on a source the
/// daemon will refuse or a destination outside the Bot's write roots. A
/// transfer never widens access: the User grants a folder first and copies
/// inside it.
fn transfer_precheck(
    state: &State,
    log: &RunLog<'_>,
    run: &crate::state::RunView,
    bot: &crate::state::BotView,
    home: Id,
    destination: Id,
    call: &LoopCall,
) -> Option<String> {
    let from_path = call
        .arguments
        .get("from_path")
        .and_then(|value| value.as_str())?;
    let to_path = call
        .arguments
        .get("to_path")
        .and_then(|value| value.as_str())?;
    let named = call
        .arguments
        .get("from_computer")
        .and_then(|value| value.as_str());
    let source = match crate::bot::computer_access::resolve_named_computer(state, run, bot, named) {
        Ok(source) => source,
        Err(reason) => return Some(reason),
    };
    if source == destination {
        return Some("transfer_file needs two different Computers".to_owned());
    }
    // A read-only SSH Computer cannot receive a file: no answer could make the
    // host write it, so the check runs before the User is asked.
    if let Some(view) = state.computers.get(&destination)
        && view.kind == "ssh"
        && view.ssh.as_ref().is_some_and(|config| config.read_only)
    {
        return Some(format!(
            "{} is a read-only SSH Computer, so it cannot receive a file",
            view.name
        ));
    }
    if from_path.split(['/', '\\']).any(|part| part == "..")
        || to_path.split(['/', '\\']).any(|part| part == "..")
    {
        return Some("transfer_file does not copy through a parent directory".to_owned());
    }
    // An SSH Computer has no daemon that could wait for a channel: the Run
    // dials it when the copy runs, so an offline-looking status blocks nothing.
    if source != home
        && state
            .computers
            .get(&source)
            .is_some_and(|view| view.kind == "local")
        && !log.links().online(source)
    {
        return Some("the source Computer is offline, so nothing can be read there now".to_owned());
    }
    if let Err(error) =
        crate::bot::computer_access::resolve_run_computer_use(state, run, bot, source)
    {
        return Some(error.message().to_owned());
    }

    let source_style = log.links().path_style(source);
    let source_access = run
        .access
        .as_ref()
        .map(|access| access.scoped(home, source))
        .unwrap_or_default();
    let isolation = log.links().read_isolation(source);
    let read = read_grant_for(ReadTarget {
        access: &source_access,
        cwd: (source == home).then_some(log.cwd.as_deref()).flatten(),
        call: &LoopCall {
            call: "transfer-source".to_owned(),
            tool: neha_loop::tools::READ_FILE.to_owned(),
            arguments: serde_json::json!({"path": from_path}),
            ..LoopCall::default()
        },
        style: source_style,
        workspace: isolation
            .as_ref()
            .and_then(|isolation| isolation.workspace.as_deref()),
        bot: &bot.id.to_string(),
        isolation: isolation.as_ref(),
    });
    match read {
        ReadDecision::Allowed => {}
        ReadDecision::Refused(reason) => return Some(reason),
        ReadDecision::Ask { .. } => {
            return Some(format!(
                "the Bot may not read {from_path} on that Computer; grant the folder before transferring"
            ));
        }
    }

    // An SSH Computer's host has no daemon fence: the approval card is the
    // boundary, and the runtime writes whatever path the User approved. A
    // Local Computer keeps its write-root check.
    let destination_is_ssh = state
        .computers
        .get(&destination)
        .is_some_and(|view| view.kind == "ssh");
    if !destination_is_ssh {
        let destination_access = run
            .access
            .as_ref()
            .map(|access| access.scoped(home, destination))
            .unwrap_or_default();
        let destination_style = log.links().path_style(destination);
        if let Some(isolation) = log.links().read_isolation(destination)
            && isolation
                .denied
                .iter()
                .any(|root| crate::bot::approval::under_root_for(to_path, root, destination_style))
        {
            return Some(format!(
                "{to_path} is a protected path on that Computer, so it cannot receive a file"
            ));
        }
        if !destination_access.full_access {
            let style = destination_style;
            let mut roots = destination_access.grants.clone();
            if destination_access.cwd_writable
                && destination == home
                && let Some(cwd) = log.cwd.as_deref()
            {
                roots.push(cwd.to_owned());
            }
            if let Some(computer) = state.computers.get(&destination)
                && !computer.workspace.is_empty()
            {
                let separator = if style == neha::folder::PathStyle::Windows {
                    '\\'
                } else {
                    '/'
                };
                roots.push(format!(
                    "{}{separator}{}",
                    computer.workspace.trim_end_matches(['/', '\\']),
                    bot.id
                ));
            }
            let absolute = to_path.starts_with('/')
                || to_path.starts_with('\\')
                || to_path.get(1..2) == Some(":");
            if absolute
                && !roots
                    .iter()
                    .any(|root| crate::bot::approval::under_root_for(to_path, root, style))
            {
                return Some(format!(
                    "the Bot may not write {to_path} on that Computer; grant the folder before transferring"
                ));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use neha::record::{
        ApprovalReason, ComputerSharing, RuleEffect, SshAuthKind, SshComputerConfig,
    };
    use serde_json::json;

    use super::{ApprovalPlan, plan_approval};
    use crate::bot::run::journal::{PromptParts, RunLog};
    use crate::commands::fixtures::{TestSpace, ask, bot_view, call, run_view};
    use crate::state::{AccessView, BotView, RunStatus, RunView};

    /// One Run on an SSH Home Computer, with the rule table a test may fill.
    struct Panel {
        space: TestSpace,
        bot: BotView,
        run: RunView,
        computer: Id,
    }

    async fn panel(read_only: bool) -> Panel {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let mut bot = bot_view();
        bot.owner = owner;
        bot.computer = computer;
        bot.chat = Id::new();
        let mut run = run_view(None);
        run.bot = bot.id;
        run.chat = bot.chat;
        run.acting = owner;
        run.computer = Some(computer);
        run.status = RunStatus::Running;
        let view = crate::entities::recorded_computer(
            computer,
            owner,
            "ssh".to_owned(),
            "/srv".to_owned(),
            "Build Box".to_owned(),
            ComputerSharing::Shared,
            false,
            Some(SshComputerConfig {
                host: "build.example.com".to_owned(),
                port: 22,
                username: "ada".to_owned(),
                host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                    .to_owned(),
                auth_kind: SshAuthKind::PrivateKey,
                read_only,
            }),
        )
        .expect("an SSH Computer view");
        {
            let mut state = space.state.write().expect("the Space state");
            state.computers.insert(computer, view);
            state.computer_order.push(computer);
            state.bots.insert(bot.id, bot.clone());
            state.runs.insert(run.id, run.clone());
        }

        Panel {
            space,
            bot,
            run,
            computer,
        }
    }

    impl Panel {
        fn plan(&self, tool: &str, arguments: serde_json::Value) -> ApprovalPlan {
            let log = RunLog {
                plane: self.space.plane.as_ref(),
                deps: self.space.deps(),
                bot: self.bot.id,
                acting: self.bot.owner,
                run: self.run.id,
                chat: self.bot.chat,
                cwd: None,
                access: AccessView::default(),
                cards: Arc::new(Mutex::new(HashMap::new())),
                attempted: Arc::new(AtomicBool::new(false)),
                parts: PromptParts {
                    bot_name: "Scout".to_owned(),
                    bot: self.bot.id,
                    chat: self.bot.chat,
                    run: self.run.id,
                    acting: self.bot.owner,
                    skills: String::new(),
                    unavailable_mcps: Vec::new(),
                    prerequisite_previews: HashMap::new(),
                    runtime: self.space.plane.runtime.clone(),
                },
                history_cursors: Vec::new(),
            };
            let state = self.space.state.read().expect("the Space state");
            plan_approval(&state, &log, &call(tool, arguments)).expect("the plan resolves")
        }
    }

    /// Writes one rule about this panel's Bot, acting User, and Computer.
    fn write_rule(panel: &Panel, effect: RuleEffect, prefix: &str) {
        let mut rule = ask("shell", Some(prefix), None);
        rule.effect = effect;
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        rule.computer = Some(panel.computer);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
    }

    #[tokio::test]
    async fn a_writable_ssh_command_asks_ssh_action_by_default() {
        let panel = panel(false).await;

        match panel.plan("shell", json!({"command": "make"})) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::SshAction);
                assert_eq!(card.computer, panel.computer);
                assert!(
                    card.lasting_scope.is_some(),
                    "the card offers a machine-bound lasting answer"
                );
            }
            _ => panic!("a writable SSH command asks before it runs"),
        }

        // A write asks the same way: the guard covers every tool the one
        // refusal authority names.
        match panel.plan(
            "write_file",
            json!({"path": "build.txt", "content": "done"}),
        ) {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::SshAction),
            _ => panic!("a writable SSH write asks before it runs"),
        }
    }

    #[tokio::test]
    async fn a_read_only_ssh_computer_refuses_a_shell_before_any_card_and_still_reads() {
        let panel = panel(true).await;

        match panel.plan("shell", json!({"command": "make"})) {
            ApprovalPlan::Refuse(reason) => assert!(
                reason.contains("Build Box is a read-only SSH Computer, so shell is refused"),
                "{reason}"
            ),
            _ => panic!("a read-only SSH Computer must refuse the shell outright"),
        }
        match panel.plan(
            "write_file",
            json!({"path": "build.txt", "content": "done"}),
        ) {
            ApprovalPlan::Refuse(reason) => assert!(
                reason.contains("so write_file is refused"),
                "a read-only host refuses the write outright: {reason}"
            ),
            _ => panic!("a read-only SSH Computer must refuse the write outright"),
        }
        assert!(
            matches!(
                panel.plan("read_file", json!({"path": "notes.txt"})),
                ApprovalPlan::Allow(_)
            ),
            "a read-only host still lets the Bot read"
        );
    }

    #[tokio::test]
    async fn a_bound_allow_rule_covers_a_writable_ssh_command() {
        let panel = panel(false).await;
        write_rule(&panel, RuleEffect::Allow, "make");

        assert!(
            matches!(
                panel.plan("shell", json!({"command": "make all"})),
                ApprovalPlan::Allow(_)
            ),
            "a lasting Allow rule bound to the Computer runs the command unasked"
        );

        // A command under another prefix is not covered by the rule.
        match panel.plan("shell", json!({"command": "rm -rf build"})) {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::SshAction),
            _ => panic!("a command outside the rule prefix asks again"),
        }
    }

    #[tokio::test]
    async fn an_explicit_ask_rule_keeps_its_rule_card_on_ssh() {
        let panel = panel(false).await;
        write_rule(&panel, RuleEffect::Ask, "make");

        match panel.plan("shell", json!({"command": "make all"})) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Rule);
                assert!(
                    card.rule.is_some(),
                    "the card names the Ask rule it answers"
                );
            }
            _ => panic!("an explicit Ask rule keeps its ordinary card"),
        }
    }
}
