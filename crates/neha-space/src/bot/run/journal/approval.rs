//! Approval decisions for Computer actions, scripts, and screens.
//!
//! The policy reads the projection and returns what the recorder must persist.
//! MCP first-call consent, Space management, and recovery identity checks keep
//! their own entry points.

use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::{
    ApprovalReason, ApprovalScope, LocalExecutionPolicy, RuleEffect, SshComputerConfig,
};
use neha_loop::{Decision, Dispatched, RecordedCall as LoopCall};
use serde_json::Value;

use crate::bot::approval::{
    ReadDecision, ReadTarget, ScriptCall, ambiguous_rule_at, ambiguous_ssh_shell, decisive_rule,
    display_scope, grant_folder_for, lasting_scope_at, persistable_grant_for, read_grant_for,
    rule_matches_at_for_target, rule_specificity, script_call,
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
    /// The source Computer a `transfer_file` card records, resolved by the
    /// precheck that ran when the card was planned. Dispatch copies from this
    /// identifier, so a rename while the card waits cannot move the bytes.
    pub(super) transfer_from: Option<Id>,
    /// The directory the action itself lands in: the Run's on its Home
    /// Computer, and the target Computer's own base directory on an SSH one.
    pub(super) cwd: Option<String>,
    /// The digest of the target SSH Computer's settings when the card was
    /// planned. Dispatch compares it with the target as it is then, so the
    /// answer cannot run on a machine the User did not see.
    pub(super) ssh_settings: Option<String>,
    /// The digest of the source SSH Computer's settings when a `transfer_file`
    /// card was planned. Dispatch compares it with the source runtime that
    /// will read the bytes, so a copy cannot leave a machine the User did not
    /// see.
    pub(super) transfer_from_settings: Option<String>,
    /// Whether Auto review may judge this card before the User sees it.
    ///
    /// Set for a tainted mutation and for a boundary card that is not a hard
    /// red line: the review Model may allow the action under its own mode, and
    /// a refusal still leaves the User the card. A hard line (an explicit Ask
    /// rule, a blind secret fill, app control, a transfer, or a cross-computer
    /// pivot) never sets it.
    pub(super) auto_review: bool,
    pub(super) dispatched: Dispatched,
}

/// Returns whether Minimal prompts may skip a routine card for this Run.
///
/// The low-friction answer belongs to an attended private conversation a
/// person is watching: a 1:1 Chat, or a non-public Group/Board whose only
/// human member is the acting User. A shared container, another User's Run,
/// and an unattended Run keep their cards.
pub(super) fn minimal_prompts_may_skip(state: &State, run: &crate::state::RunView) -> bool {
    // A Local Computer belongs to its owner. Another User's Run there never
    // takes the low-friction shortcut, whatever conversation it runs in.
    if let Some(bot) = state.bots.get(&run.bot) {
        let home = crate::bot::computer_access::home_computer(run, bot);
        if state
            .computers
            .get(&home)
            .is_some_and(|computer| computer.kind == "local" && computer.owner != run.acting)
        {
            return false;
        }
    }
    state.attended_for_management(run)
        && crate::state::StateAccess::is_solo_owner_container(state, run.chat, run.acting)
}

/// Why a Local action another User cannot have answered is refused outright.
const LOCAL_OWNER_ONLY_REFUSAL: &str = "This Bot runs on its owner's Local Computer; only the \
     machine's owner can approve Local actions here. Move the Bot to a Hosted Computer to share it.";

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
#[cfg(test)]
pub(super) fn plan_approval(
    state: &State,
    log: &RunLog<'_>,
    call: &LoopCall,
) -> Result<ApprovalPlan, LoopError> {
    plan_approval_bound(state, log, call, None)
}

/// Decides one action with the outside-taint evidence read from the record.
///
/// A Subagent continuation replays earlier turns that may have left Hot, so
/// the synchronous projection alone cannot prove its private history clean.
pub(super) async fn plan_approval_async(
    log: &RunLog<'_>,
    call: &LoopCall,
) -> Result<ApprovalPlan, LoopError> {
    // Read only the continuation identity and Hot flags, then release the lock
    // for the record query. The plan itself is built from a fresh State below
    // so a drain or rule written during the query is not lost.
    let history = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let run = state
            .runs
            .get(&log.run)
            .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?
            .clone();
        crate::bot::computer_access::subagent_history(&state, &run)
    };
    let outside = match history {
        Some(history) => {
            crate::bot::computer_access::subagent_history_tainted(&log.store().reader(), &history)
                .await
        }
        None => false,
    };
    // A `process_write` into a background session another Run started is a
    // cross-Run reach: the row's anchor names the Run that started it, while a
    // wake Run's own anchor is the same Message. Read that evidence outside
    // the state lock; the planner below turns it into a first-use card when the
    // Group's answer covered only the starting Run.
    let cross_run_background = writes_another_runs_background_process(log, call).await;
    // A Pod drain that began during the query must not write a card.
    if log.pod_draining() {
        return Err(LoopError::Draining);
    }
    let plan = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        plan_approval_bound_with_taint(
            &state,
            log,
            call,
            None,
            Some(outside),
            cross_run_background,
        )?
    };
    // Verify every Vault secret referenced by a blind-typing action opens and
    // fits within the typing limit before writing an Approval Card: the User
    // should never approve a call destined to fail on an unreadable or empty
    // entry. The unsealed value is dropped immediately and never retained here.
    if matches!(&plan, ApprovalPlan::Wait(_)) {
        for (entry_name, field) in screen_secret_fills(call) {
            if let Err(reason) = crate::vault::resolve_secret_field(
                &log.store().record(),
                log.state(),
                log.plane.secrets.as_ref(),
                crate::vault::SecretFieldTarget {
                    owner: log.acting,
                    bot: log.bot,
                    run: log.run,
                    entry_name: &entry_name,
                    field: field.as_deref(),
                },
            )
            .await
            {
                return Ok(ApprovalPlan::Refuse(reason));
            }
        }
    }
    Ok(plan)
}

/// Decides one ordinary Computer, script, or screen action against a bound SSH
/// snapshot.
///
/// A dispatch may hold the settings and default directory of the runtime it
/// bound for one SSH Computer. `bound` replaces the target Computer's recorded
/// SSH settings and Workspace with that snapshot, and every other rule of the
/// decision stays the same. A call the policy allowed without a card has no
/// answer to compare, so dispatch asks this same authority again: anything but
/// an [`ApprovalPlan::Allow`] means the machine the action would reach is not
/// the one the decision named.
pub(super) fn plan_approval_bound(
    state: &State,
    log: &RunLog<'_>,
    call: &LoopCall,
    bound: Option<(&SshComputerConfig, &str)>,
) -> Result<ApprovalPlan, LoopError> {
    plan_approval_bound_with_taint(state, log, call, bound, None, false)
}

/// Whether a `process_write` targets a background session another Run started.
///
/// The durable row anchors the process to the Message its starting Run read,
/// so a Run whose own Message is a different one is a later Run. A process
/// wake is always a later Run: its origin is the terminal event itself, and it
/// reads the same anchor Message only so the wake routes into its Thread.
async fn writes_another_runs_background_process(log: &RunLog<'_>, call: &LoopCall) -> bool {
    if call.tool != neha_loop::tools::PROCESS_WRITE {
        return false;
    }
    let Some(session) = call.arguments.get("session").and_then(Value::as_str) else {
        return false;
    };
    let target = {
        let Ok(state) = log.state().read() else {
            return false;
        };
        let Some(run) = state.runs.get(&log.run) else {
            return false;
        };
        let Some(bot) = state.bots.get(&run.bot) else {
            return false;
        };
        crate::bot::computer_access::resolve_tool_target(&state, run, bot, &call.arguments)
            .ok()
            .map(|computer| (run.message, run.origin, computer))
    };
    let Some((message, origin, computer)) = target else {
        return false;
    };
    match log
        .store()
        .background_process(computer, session.to_owned())
        .await
    {
        Ok(Some(row)) => {
            row.origin_message_id != message || origin == neha::record::RunOrigin::ProcessEvent
        }
        _ => false,
    }
}

/// Extracts every `(entry, field)` Vault secret reference that a screen or
/// Local app call asks to blindly type.
fn screen_secret_fills(call: &LoopCall) -> Vec<(String, Option<String>)> {
    match call.tool.as_str() {
        neha_loop::tools::SCREEN_ACT => call
            .arguments
            .get("actions")
            .and_then(Value::as_array)
            .map(|actions| {
                actions
                    .iter()
                    .filter(|action| {
                        action.get("kind").and_then(Value::as_str) == Some("type_secret")
                    })
                    .filter_map(|action| {
                        let entry = action.get("entry").and_then(Value::as_str)?.to_owned();
                        let field = action
                            .get("field")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        Some((entry, field))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        neha_loop::tools::APP_TYPE_SECRET => call
            .arguments
            .get("entry")
            .and_then(Value::as_str)
            .map(|entry| {
                let field = call
                    .arguments
                    .get("field")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                vec![(entry.to_owned(), field)]
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The one approval policy, with optional evidence that the Run read outside
/// its target when the projection alone cannot prove it.
fn plan_approval_bound_with_taint(
    state: &State,
    log: &RunLog<'_>,
    call: &LoopCall,
    bound: Option<(&SshComputerConfig, &str)>,
    outside_taint: Option<bool>,
    cross_run_background: bool,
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
    if let Some(reason) = log.plane.quota.draining_reason(computer) {
        return Ok(ApprovalPlan::Refuse(reason));
    }
    let mut computer_view = state
        .computers
        .get(&computer)
        .cloned()
        .ok_or_else(|| LoopError::Record("the run has no Computer".to_owned()))?;
    // The snapshot a dispatch bound overrides what the record says about the
    // SSH settings and the default directory; everything else, including the
    // Computer's identity and kind, comes from the record.
    if let Some((config, workspace)) = bound {
        computer_view.ssh = Some(config.clone());
        computer_view.workspace = workspace.to_owned();
    }
    // A Local Computer's actions are answered by its owner. When the Run acts
    // for another User, a private Chat the owner cannot reach or a shared
    // Group/Board the owner cannot write in would leave a card nobody may
    // answer; refuse it outright and say what to change instead.
    if computer_view.kind == "local"
        && run.acting != computer_view.owner
        && call.tool != neha_loop::tools::PROCESS_STOP
        && !state.local_computer_owner_can_answer(run.chat, run.acting, bot.id, computer_view.owner)
    {
        return Ok(ApprovalPlan::Refuse(LOCAL_OWNER_ONLY_REFUSAL.to_owned()));
    }
    // A Local Computer that is offline answers before a card: an answer could
    // not run, and the Model must say so instead of asking the User to approve
    // a command the machine will never see. Home and granted Local share this
    // rule; a sleeping Hosted Computer still asks and wakes on approval. An SSH
    // Computer is never offline in that sense: the Space dials it when the
    // action runs, and a host that cannot answer fails the action instead of
    // the card. This check runs before a transfer's path precheck, which would
    // otherwise use the style of an absent machine and report a misleading
    // write refusal.
    if computer_view.kind == "local" && !log.links().online(computer) {
        return Ok(ApprovalPlan::Refuse(format!(
            "{} is offline, so nothing can run there now",
            computer_view.name
        )));
    }
    // A file copy is checked at both ends before its card: a card that cannot
    // run because the source is unreadable or the destination unwritable must
    // not ask the User to approve it. The source the precheck resolved travels
    // with the card so dispatch cannot resolve another one.
    let transfer_from = if call.tool == neha_loop::tools::TRANSFER_FILE {
        match transfer_precheck(state, log, &run, &bot, home, computer, call) {
            Ok(source) => Some(source),
            Err(reason) => return Ok(ApprovalPlan::Refuse(reason)),
        }
    } else {
        None
    };
    // A copy's card seals the source end too: the precheck resolved that
    // Computer, and dispatch reads through the runtime it binds there, so a
    // change to either machine while the card waits cannot move the bytes to
    // a source or destination the User never saw. A Local source has no SSH
    // settings to seal.
    let transfer_from_settings = transfer_from.and_then(|source| {
        let view = state.computers.get(&source)?;
        view.ssh.as_ref().map(|config| {
            log.plane
                .computer
                .ssh_settings_digest(config, &view.workspace)
        })
    });
    // A Computer whose known channel version predates the process frames
    // cannot serve any of these tools, and one older than
    // `PROCESS_CWD_WAIT_VERSION` cannot serve `cwd` or `wait_for_exit`.
    // Refusing here keeps the first-use card (and the Vault audit behind it)
    // from asking for work the machine will never accept; the final gate after
    // the lazy bind stays as the last word.
    if neha_loop::tools::is_process(&call.tool)
        && let Some(version) = log.links().channel_version(computer)
    {
        if let Some(reason) = crate::remote::process_version_refusal(version) {
            return Ok(ApprovalPlan::Refuse(reason));
        }
        if call.tool == neha_loop::tools::PROCESS_START
            && call.arguments.get("cwd").is_some_and(|cwd| !cwd.is_null())
            && let Some(reason) = crate::remote::process_cwd_version_refusal(version)
        {
            return Ok(ApprovalPlan::Refuse(reason));
        }
        if call.tool == neha_loop::tools::PROCESS_READ
            && call
                .arguments
                .get("wait_for_exit")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            && let Some(reason) = crate::remote::process_wait_for_exit_version_refusal(version)
        {
            return Ok(ApprovalPlan::Refuse(reason));
        }
        // A Computer older than the background frames would drop the whole
        // channel on an unknown field or silently ignore the request. Refuse
        // here so no card promises work the machine cannot accept.
        let present = |name: &str| {
            call.arguments
                .get(name)
                .is_some_and(|value| !value.is_null())
        };
        let background_requested = call.tool == neha_loop::tools::PROCESS_START
            && (call
                .arguments
                .get("background")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
                || present("label")
                || present("notify_on_exit")
                || present("watch_idle_secs")
                || present("watch_max_secs"))
            || call.tool == neha_loop::tools::PROCESS_READ
                && (call
                    .arguments
                    .get("view")
                    .and_then(serde_json::Value::as_str)
                    == Some("screen")
                    || present("watch_idle_secs"))
            || call.tool == neha_loop::tools::PROCESS_WRITE && present("watch_idle_secs");
        if background_requested
            && let Some(reason) = crate::remote::process_background_version_refusal(version)
        {
            return Ok(ApprovalPlan::Refuse(reason));
        }
    }
    let style = log.links().path_style(computer);
    // First-use answers belong to a Local Computer's file fence. An SSH host
    // has no fence to consent to, so its own guard below decides every action.
    let local = computer_view.kind == "local";
    let ssh = computer_view.kind == "ssh";
    // Whether this Run read text the target Computer did not produce. A Local
    // Computer now runs natively, so this is also the one prompt-injection
    // boundary that gates its mutations.
    let tainted = outside_taint.unwrap_or(false)
        || crate::bot::computer_access::tainted_outside_computer(state, &run, computer);
    // A Group's FirstUseLocal answer covers its own Run only, so it counts
    // beside the lasting first-use allowance and never writes one. The
    // process-write gate below uses it too: a background process outlives the
    // Run that started it, so a later Run on the same machine may not inherit
    // an answer that other Run received.
    let first_use = local
        && !state.first_use_allowed(bot.id, log.acting, computer)
        && !state.local_run_allowed(log.run);
    // Stopping a session is cleanup, not new execution. A paused Local
    // Computer and a shared non-owner Bot still need to end background work
    // the machine already started; the daemon only stops a session whose
    // Space-derived owner key matches the Run's, so no approval is needed.
    if local && call.tool == neha_loop::tools::PROCESS_STOP {
        return Ok(ApprovalPlan::Allow(Dispatched {
            script: None,
            mcp: None,
            computer: (computer != home).then_some(computer),
        }));
    }
    // A paused Local Computer refuses every new action before any policy,
    // stored rule, or same-Run consent can allow it: this is the owner's
    // kill switch, so it runs before every early Allow below.
    if local
        && state.effective_local_execution_policy(&computer_view) == LocalExecutionPolicy::Disabled
    {
        return Ok(ApprovalPlan::Refuse(format!(
            "execution on {} is paused, so nothing runs there now. Ask its owner to change Settings -> Computers.",
            computer_view.name
        )));
    }
    // A managed session runs on a Computer this Space hosts. An SSH host has
    // no session to start or reach, and asking for approval - or recording the
    // Vault use behind one - would promise work the machine can never do.
    if ssh && neha_loop::tools::is_process(&call.tool) {
        return Ok(ApprovalPlan::Refuse(
            "an SSH Computer does not run managed process sessions; run them on a Computer this Space hosts"
                .to_owned(),
        ));
    }
    // The directory a relative path on the target resolves against. The Run's
    // own directory belongs to its Home Computer; a granted Computer has none
    // and works in its Workspace, and an SSH Home with no Run directory does
    // the same. The card, rule matching, and a lasting scope all name this one
    // directory, so they agree with the path the action really reaches.
    let base_cwd: Option<String> = if ssh {
        // A recorded Workspace is an approval base only when it is absolute. A
        // relative one (`.`) is where the host starts the action, but it names
        // no absolute directory the Space could judge a path under, so a
        // relative path on that target is unnameable and no rule covers it.
        let workspace = style
            .is_absolute(&computer_view.workspace)
            .then(|| computer_view.workspace.clone());
        if computer == home {
            log.cwd.clone().or(workspace)
        } else {
            workspace
        }
    } else {
        log.cwd.clone()
    };
    // An SSH host resolves a path against that directory; every other Computer
    // keeps the Run's own meaning of a path. The judged call carries the target
    // the host reaches, so a prefix rule cannot be escaped with a parent
    // directory the host would fold away, and it is the one place that decides
    // whether the path can be named at all.
    let judged_ssh =
        ssh.then(|| crate::bot::approval::ssh_resolved_call(call, base_cwd.as_deref(), style));
    let (judged, ssh_path_unnamed) = match judged_ssh.as_ref() {
        Some(judged) => (&judged.call, judged.path_unnamed),
        None => (call, false),
    };
    let judged_cwd = if ssh { None } else { base_cwd.as_deref() };
    // Whether this call runs or writes on an SSH Computer. Its host has no
    // fence, so every such action asks by default; a read-only host refuses it
    // outright. `read_only_refusal` is the one authority on which tools those
    // are, and the runtime repeats its refusal at dispatch.
    let ssh_guard = ssh
        && log
            .plane
            .computer
            .ssh_read_only_refusal(&call.tool)
            .is_some();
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
    // Reading or steering a session the Run already started asks no second
    // card: the Computer refuses any request that does not name this Run's own
    // session. A write is still a write on that Computer, so it keeps the same
    // cross-boundary confirmation a shell write has; its command was approved
    // when the session started, so no command rule applies again.
    if neha_loop::tools::is_process_lifecycle(&call.tool) {
        let writes = call.tool == neha_loop::tools::PROCESS_WRITE
            && (call
                .arguments
                .get("input")
                .and_then(Value::as_str)
                .is_some_and(|input| !input.is_empty())
                || call
                    .arguments
                    .get("signal")
                    .and_then(Value::as_str)
                    .is_some_and(|signal| !signal.is_empty()));
        let process_card =
            |reason: ApprovalReason, lasting: Option<ApprovalScope>, auto_review: bool| {
                let lasting_scope_display = lasting.as_ref().map(display_scope);
                ApprovalPlan::Wait(Box::new(ApprovalCard {
                    bot: bot.id,
                    computer,
                    path_style: style,
                    chat: run.chat,
                    reason,
                    ambiguous: false,
                    rule: None,
                    lasting_scope: lasting,
                    lasting_scope_display,
                    grant_folder: None,
                    read_grant_folder: None,
                    transfer_from: None,
                    cwd: None,
                    ssh_settings: None,
                    transfer_from_settings: None,
                    auto_review,
                    dispatched: Dispatched {
                        script: None,
                        mcp: None,
                        computer: (computer != home).then_some(computer),
                    },
                }))
            };
        // Another User's Local action waits for the machine's owner every
        // time: the consent sets belong to the owner's own conversations, and
        // no lifecycle call except the cleanup stop above is an exception.
        if local && run.acting != computer_view.owner {
            return Ok(if first_use {
                process_card(ApprovalReason::FirstUseLocal, None, false)
            } else {
                process_card(ApprovalReason::Review, None, false)
            });
        }
        // A write into a background process another Run started reaches the
        // same Local Computer without any first use of this Run's own. A
        // Group's first-use answer is deliberately Run-scoped, so the later
        // Run asks the human once before words from an untrusted terminal are
        // typed into the machine. The human's own decision outranks the
        // reviewer model's.
        if writes && cross_run_background && first_use {
            return Ok(process_card(ApprovalReason::FirstUseLocal, None, false));
        }
        // A process wake reads a terminal snapshot or output a program wrote,
        // and that text is exactly how a prompt injection reaches a Model. A
        // write into the terminal runs on the machine the Bot already has
        // access to, so it must never run unattended on the strength of text
        // the machine itself printed: it asks once, with no lasting scope.
        if call.tool == neha_loop::tools::PROCESS_WRITE
            && run.origin == neha::record::RunOrigin::ProcessEvent
        {
            // A process wake writes on the strength of text a program printed,
            // which is exactly a prompt-injection path: the human answers this
            // one, never a reviewer Model.
            return Ok(process_card(ApprovalReason::Review, None, false));
        }
        // A background write on a Local Computer keeps every gate its process
        // start had: another User's one-time confirmation, the owner's
        // per-machine policy, a shared container, and an unattended Run.
        if local && writes {
            let policy = state.effective_local_execution_policy(&computer_view);
            let solo =
                crate::state::StateAccess::is_solo_owner_container(state, run.chat, run.acting);
            let attended = state.attended_for_management(&run);
            if first_use && (!solo || !attended || policy == LocalExecutionPolicy::AskFirst) {
                return Ok(process_card(
                    ApprovalReason::FirstUseLocal,
                    attended.then_some(ApprovalScope::LocalComputer { computer }),
                    false,
                ));
            }
            // Words a Run read outside this machine must not be typed into a
            // terminal on it: the write asks once, and no lasting answer
            // covers it. A reviewer Model may judge the write but never waive
            // the card.
            if tainted {
                return Ok(process_card(ApprovalReason::Review, None, true));
            }
            if !solo {
                return Ok(process_card(ApprovalReason::Review, None, true));
            }
            if !attended {
                return Ok(if run.origin != neha::record::RunOrigin::User {
                    process_card(ApprovalReason::Review, None, true)
                } else {
                    process_card(ApprovalReason::Rule, None, true)
                });
            }
            match policy {
                LocalExecutionPolicy::Allow | LocalExecutionPolicy::AskFirst => {
                    return Ok(ApprovalPlan::Allow(Dispatched {
                        script: None,
                        mcp: None,
                        computer: (computer != home).then_some(computer),
                    }));
                }
                LocalExecutionPolicy::AskEvery => {
                    let never_ask = state.approval_mode(log.acting)
                        == neha::record::ApprovalMode::NeverAsk
                        && minimal_prompts_may_skip(state, &run);
                    if never_ask {
                        return Ok(ApprovalPlan::Allow(Dispatched {
                            script: None,
                            mcp: None,
                            computer: (computer != home).then_some(computer),
                        }));
                    }
                    return Ok(process_card(ApprovalReason::Rule, None, true));
                }
                LocalExecutionPolicy::Disabled => unreachable!("refused above"),
            }
        }
        let cross_boundary = writes
            && crate::bot::computer_access::requires_cross_boundary_card(
                &call.tool,
                granted,
                computer == home && ssh,
                local || ssh,
                tainted,
            );
        if cross_boundary {
            // A managed session's card names no source, no directory, and no
            // SSH settings: the session holds the environment its start
            // already approved, and these tools never run on an SSH host.
            return Ok(process_card(
                ApprovalReason::CrossComputerPivot,
                None,
                false,
            ));
        }
        return Ok(ApprovalPlan::Allow(Dispatched {
            script: None,
            mcp: None,
            computer: (computer != home).then_some(computer),
        }));
    }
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
    // A managed start is a shell command under the same fence, so the User's
    // `shell` rules and consent judge it; the card and the record keep the
    // tool's own name.
    let approval_tool = neha_loop::tools::approval_tool(&call.tool);
    let tool_rules: Vec<RuleView> = state
        .rules_of(bot.id)
        .into_iter()
        .filter(|rule| rule.user == log.acting && rule.tool == approval_tool)
        .cloned()
        .collect();
    // A rule covers one Computer. A record written before this dimension
    // existed covers a Local or Hosted Home Computer only: an SSH Computer has
    // no fence such a rule could consent to, so no unbound rule covers it.
    let covering: Vec<RuleView> = tool_rules
        .iter()
        .filter(|rule| match rule.computer.or(rule.app_computer) {
            Some(covered) => covered == computer,
            None => !ssh && computer == home,
        })
        .cloned()
        .collect();
    let matching: Vec<RuleView> = covering
        .iter()
        .filter(|rule| {
            rule_matches_at_for_target(rule, judged, judged_cwd, script.as_ref(), style, ssh)
        })
        // A path the Space cannot name matches no Allow rule, not even one that
        // names no prefix: a whole-tool answer would approve a target the User
        // never saw. An Ask rule keeps its ordinary card, and a lasting scope is
        // already denied because the judged call carries no path.
        .filter(|rule| !ssh_path_unnamed || rule.effect == RuleEffect::Ask)
        .cloned()
        .collect();
    let app_tool = neha_loop::tools::APP_NAMES.contains(&call.tool.as_str());
    if app_tool && !log.links().offers_apps(&computer_view, log.acting) {
        return Ok(ApprovalPlan::Refuse(
            "Local app control requires the Computer owner and a ready driver".into(),
        ));
    }
    let explicit_ask = matching.iter().any(|rule| rule.effect == RuleEffect::Ask);
    // A path the Space cannot name leaves the judged call without one, so a
    // prefix Ask rule no longer matches it. The User's explicit boundary still
    // stands for the whole tool: reads on an SSH host are otherwise allowed by
    // default, and would silently pass a prefix Ask rule the target defeats.
    // No Ask rule on this Computer leaves the ordinary behaviour: a read runs,
    // and a write gets its own SSH card.
    let unnamed_ask =
        ssh_path_unnamed && covering.iter().any(|rule| rule.effect == RuleEffect::Ask);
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
    // On an SSH Computer only a rule bound to that Computer takes part in the
    // judgement, and the target is the path the host really reaches.
    let ambiguous_form = if ssh {
        // The SSH guard asks for every execution and write by itself, so no
        // Ask rule signals that a form defeats a prefix. A lasting Allow rule
        // for one command (`ls`) must not cover a compound one (`ls; rm -rf /`):
        // the guard checks the shell form whether or not a rule exists.
        (ssh_guard && ambiguous_ssh_shell(call))
            || ambiguous_rule_at(judged, &covering, judged_cwd, style)
    } else {
        ambiguous_rule_at(call, &tool_rules, log.cwd.as_deref(), style)
    };
    // A copy between two filesystems is a cross-boundary move whatever the
    // Run read before: the User confirms which machine receives the bytes.
    let forced_transfer = call.tool == neha_loop::tools::TRANSFER_FILE;
    // Blind typing a secret into a screen or desktop app resolves every named
    // entry before Approval. Current-Run submissions and grants were just
    // authorized by the User for this Run; pre-existing saved entries ask a
    // one-time confirmation so untrusted screen content cannot silently
    // exfiltrate saved passwords.
    let secret_fills = screen_secret_fills(call);
    if !secret_fills.is_empty()
        && let Some(version) = log.links().channel_version(computer)
        && let Some(reason) = crate::remote::secret_screen_version_refusal(version)
    {
        return Ok(ApprovalPlan::Refuse(reason));
    }
    let mut forced_secret_fill = false;
    for (entry_name, field) in &secret_fills {
        let Some(entry) = state
            .usable_vault_entries(log.acting, log.bot, Some(log.run))
            .into_iter()
            .rev()
            .find(|entry| {
                entry.kind == neha::vault::VaultKind::Secret && entry.name == *entry_name
            })
        else {
            return Ok(ApprovalPlan::Refuse(format!(
                "no Vault entry named \"{entry_name}\" is available to you"
            )));
        };
        if let Err(reason) = crate::vault::resolve_secret_field_key(
            entry_name,
            entry.entry_schema().as_ref(),
            field.as_deref(),
        ) {
            return Ok(ApprovalPlan::Refuse(reason));
        }
        let authorized_in_run = entry.ephemeral_run == Some(log.run)
            || state.vault_requests.values().any(|request| {
                request.run == log.run
                    && ((request.saved && request.request == entry.entry)
                        || request.granted_entry == Some(entry.entry))
            });
        if !authorized_in_run {
            forced_secret_fill = true;
        }
    }
    // A local app action runs only on the consent this run recorded, or on a
    // lasting rule the answer to that consent wrote. A rule that merely shares
    // a screen tool's name is no consent.
    let app_allowed = app_tool
        && (state.app_control_runs.contains(&(log.run, computer))
            || matching.iter().any(|r| {
                r.computer.or(r.app_computer) == Some(computer) && r.effect == RuleEffect::Allow
            }));
    let identity = script.as_ref().map(ScriptCall::identity);
    if app_allowed && !explicit_ask && !ambiguous_form && !forced_secret_fill {
        // An answer to this run's first app control covers the rest of the
        // run, and a lasting answer's rule covers later runs. A User's Ask
        // rule still wins over both.
        return Ok(ApprovalPlan::Allow(Dispatched {
            script: identity,
            mcp: None,
            computer: (computer != home).then_some(computer),
        }));
    }
    if local {
        // A Local Computer now runs natively as its owner. Folder Grants and
        // read grants no longer fence anything here: the per-machine execution
        // policy, the ownership/attendance boundaries, and the external-taint
        // defense below are the whole decision. Hosted and SSH Computers keep
        // their existing rules and grant cards untouched.
        let policy = state.effective_local_execution_policy(&computer_view);
        // A 1:1 Chat and a non-public single-owner Group or Board carry the
        // same trust. A shared container, another User's message, and an
        // unattended Run never take the owner's Allow shortcut.
        let solo = crate::state::StateAccess::is_solo_owner_container(state, run.chat, run.acting);
        // The policy dimension: every execution or write changes the machine,
        // including a shell pipeline the classifier proves read-only (it still
        // starts a process). The taint dimension is narrower: a read-only
        // pipeline produces no effect an injected instruction could use.
        let read_only_shell = call.tool == neha_loop::tools::SHELL
            && call
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(|command| {
                    crate::bot::approval::is_read_only_shell_command_for(command, style)
                });
        let changes_machine = matches!(
            call.tool.as_str(),
            neha_loop::tools::WRITE_FILE
                | neha_loop::tools::RUN_SKILL_SCRIPT
                | neha_loop::tools::PROCESS_START
                | neha_loop::tools::TRANSFER_FILE
                | neha_loop::tools::SHELL
        );
        let tainted_mutation =
            changes_machine && (call.tool != neha_loop::tools::SHELL || !read_only_shell);
        let local_dispatched = || Dispatched {
            script: identity.clone(),
            mcp: None,
            computer: (computer != home).then_some(computer),
        };
        let attended = state.attended_for_management(&run);
        let local_card =
            |reason: ApprovalReason, lasting: Option<ApprovalScope>, auto_review: bool| {
                // A Run nobody watches may not answer a rule, review, or
                // first-use card with persistent whole-machine trust. The
                // owner answers an unattended first-use card once; a watcher
                // check still records the Bot's first use on replay, but the
                // card itself offers no lasting machine consent.
                let lasting = if attended { lasting } else { None };
                let lasting_scope_display = lasting.as_ref().map(display_scope);
                ApprovalPlan::Wait(Box::new(ApprovalCard {
                    bot: bot.id,
                    computer,
                    path_style: style,
                    chat: run.chat,
                    reason,
                    ambiguous: false,
                    rule: None,
                    lasting_scope: lasting,
                    lasting_scope_display,
                    grant_folder: None,
                    read_grant_folder: None,
                    transfer_from,
                    cwd: approval_card_cwd(call, base_cwd.as_deref(), style),
                    ssh_settings: None,
                    transfer_from_settings: transfer_from_settings.clone(),
                    auto_review,
                    dispatched: local_dispatched(),
                }))
            };
        // (b) Hard red lines and the User's own Ask rules decide before any
        // policy shortcut. A more specific Allow rule still beats a wider Ask
        // one, exactly as the ordinary rule logic decides it. An ambiguous
        // form raises the ordinary rule card so a prefix Ask rule cannot be
        // bypassed.
        let rule_decision = decisive_rule(&matching);
        let rule_wait = rule_decision == Some(Decision::Wait);
        if rule_wait || ambiguous_form {
            let rule = (!ambiguous_form)
                .then(|| {
                    matching
                        .iter()
                        .filter(|rule| rule.effect == RuleEffect::Ask)
                        .max_by_key(|rule| rule_specificity(rule))
                        .map(|rule| rule.rule)
                })
                .flatten();
            // An ambiguous form still offers the range its first word names:
            // the User answering "Always allow" widens exactly that prefix,
            // and the Ask rule it cannot cover stays for other forms. An
            // unattended Run's answer never lasts.
            let lasting = attended
                .then(|| lasting_scope_at(judged, judged_cwd, style))
                .flatten();
            let lasting_scope_display = lasting.as_ref().map(display_scope);
            return Ok(ApprovalPlan::Wait(Box::new(ApprovalCard {
                bot: bot.id,
                computer,
                path_style: style,
                chat: run.chat,
                reason: ApprovalReason::Rule,
                ambiguous: ambiguous_form,
                rule,
                lasting_scope: lasting,
                lasting_scope_display,
                grant_folder: None,
                read_grant_folder: None,
                transfer_from,
                cwd: approval_card_cwd(call, base_cwd.as_deref(), style),
                ssh_settings: None,
                transfer_from_settings: transfer_from_settings.clone(),
                auto_review: false,
                dispatched: local_dispatched(),
            })));
        }
        if forced_transfer {
            // A copy between two filesystems always asks which machine
            // receives the bytes, whatever the policy says.
            return Ok(local_card(ApprovalReason::CrossComputerPivot, None, false));
        }
        if forced_secret_fill {
            // Blind-typing a saved Vault secret never reaches a review Model:
            // it is a hard line answered by the User once.
            return Ok(local_card(ApprovalReason::Review, None, false));
        }
        if app_tool {
            // App control is offered only to the machine owner while a person
            // watches the Run: an unattended Run cannot leave a card waiting
            // for a driver nobody will watch.
            if !state.attended_for_management(&run) {
                return Ok(ApprovalPlan::Refuse(
                    "app control requires the machine owner watching this conversation".to_owned(),
                ));
            }
            // The first one always asks before a later lasting consent covers
            // the family.
            return Ok(local_card(
                ApprovalReason::FirstAppControl,
                Some(ApprovalScope::AppControl { computer }),
                false,
            ));
        }
        if crate::bot::computer_access::requires_cross_boundary_card(
            &call.tool, granted, false, true, tainted,
        ) {
            // A granted Computer reached with outside content keeps the
            // existing one-time pivot card.
            return Ok(local_card(ApprovalReason::CrossComputerPivot, None, false));
        }
        // Another User's Local action waits for the machine's owner every
        // time: the consent sets belong to the owner's own conversations, and
        // another User's answer never lets it run or makes it reviewable.
        if run.acting != computer_view.owner {
            if first_use {
                return Ok(local_card(ApprovalReason::FirstUseLocal, None, false));
            }
            return Ok(local_card(ApprovalReason::Review, None, false));
        }
        // A read changes nothing: it follows the stored rules and the
        // machine's first-use question, never a mutation boundary.
        if !changes_machine {
            let first_use_read = first_use && policy == LocalExecutionPolicy::AskFirst;
            if first_use_read {
                return Ok(local_card(
                    ApprovalReason::FirstUseLocal,
                    Some(ApprovalScope::LocalComputer { computer }),
                    false,
                ));
            }
            return Ok(ApprovalPlan::Allow(local_dispatched()));
        }
        // A first use the owner must answer is a hard human boundary: external
        // taint can only tighten an approval, never turn this card into an
        // auto-reviewed one.
        let first_use_card =
            first_use && (!solo || !attended || policy == LocalExecutionPolicy::AskFirst);
        if first_use_card {
            return Ok(local_card(
                ApprovalReason::FirstUseLocal,
                Some(ApprovalScope::LocalComputer { computer }),
                false,
            ));
        }
        // A script's first run is a hard human boundary too. Only the cautious
        // AskEvery policy in the owner's watched, solo conversation reaches
        // it; a shared or unattended Run keeps its own boundary card below.
        if script_first
            && !explicit_ask
            && attended
            && solo
            && policy == LocalExecutionPolicy::AskEvery
            && rule_decision.is_none()
            && !never_ask
        {
            return Ok(local_card(
                ApprovalReason::FirstScriptRun,
                lasting_scope_at(judged, judged_cwd, style),
                false,
            ));
        }
        // (e) A Run that read external content may keep reading, but it may
        // not change the machine on the strength of the Allow policy. A
        // read-only pipeline still passes.
        if tainted && tainted_mutation {
            return Ok(local_card(ApprovalReason::Review, None, true));
        }
        // (c) A shared container never inherits the owner's Allow shortcut:
        // an execution or write there needs the first-use answer or a
        // one-time confirmation, and never makes a lasting rule.
        if !solo {
            return Ok(local_card(ApprovalReason::Review, None, true));
        }
        // (d) An unattended Run never takes the machine's Allow policy or a
        // retired first-use consent as a silent pass, even in the owner's
        // solo conversation. Its stored Allow rules still decide; otherwise
        // the mutation asks, and a configured reviewer may judge it.
        if !attended {
            // A read-only pipeline is not a mutation: a Watcher's fixed `cat`
            // check keeps running without a card.
            if !tainted_mutation {
                return Ok(ApprovalPlan::Allow(local_dispatched()));
            }
            // An externally triggered Run (Automation, Watcher, process wake,
            // Board Task, Subagent delivery) may not run a host command on the
            // strength of a stored Allow rule either: the external event asks
            // the reviewer or the User, while a user-origin handoff keeps its
            // own stored rules.
            if run.origin != neha::record::RunOrigin::User {
                return Ok(local_card(ApprovalReason::Review, None, true));
            }
            // A handoff needs its stored rule: neither machine policy passes
            // silently here.
            return match rule_decision {
                Some(Decision::Allow) => Ok(ApprovalPlan::Allow(local_dispatched())),
                _ => Ok(local_card(ApprovalReason::Rule, None, true)),
            };
        }
        // (f) The owner's per-machine policy for a clean Run the boundaries
        // above did not catch: the owner's watched, solo conversation.
        return match policy {
            LocalExecutionPolicy::Allow => Ok(ApprovalPlan::Allow(local_dispatched())),
            LocalExecutionPolicy::AskFirst => {
                // The first-use card was raised above; a later mutation runs
                // under the owner's consent.
                Ok(ApprovalPlan::Allow(local_dispatched()))
            }
            LocalExecutionPolicy::AskEvery => {
                match rule_decision {
                    // A stored Allow rule (or a more specific Allow than Ask)
                    // lets the routine action run without a card.
                    Some(Decision::Allow) => Ok(ApprovalPlan::Allow(local_dispatched())),
                    // The explicit Ask rule was answered above; a wait rule
                    // here is unreachable but still fails closed.
                    Some(Decision::Wait) => Ok(local_card(ApprovalReason::Rule, None, false)),
                    None => {
                        // Minimal prompts skips the routine AskEvery card,
                        // never the taint or boundary cards above.
                        if never_ask {
                            return Ok(ApprovalPlan::Allow(local_dispatched()));
                        }
                        // A first script run keeps its own derived scope
                        // above; an ordinary mutation offers the command or
                        // path scope a later stored Allow rule would cover.
                        Ok(local_card(
                            ApprovalReason::Rule,
                            lasting_scope_at(judged, judged_cwd, style),
                            true,
                        ))
                    }
                }
            }
            LocalExecutionPolicy::Disabled => unreachable!("refused above"),
        };
    }
    if !local
        && !ssh_guard
        && !explicit_ask
        && !ambiguous_form
        && !forced_transfer
        && !forced_secret_fill
        && !unnamed_ask
    {
        // A Hosted Computer is an isolated sandbox, so its built-in actions
        // never ask by themselves. A User who wants to be asked writes an
        // explicit Ask rule for the tool, which still asks through the ordinary
        // rule logic below. An SSH Computer is no sandbox: its guard keeps the
        // ordinary rule logic in charge of every execution and write.
        // A path the Space cannot name never takes this early allow: the Ask
        // rule below must still see it.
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
    let supports_grants = log.links().access_capabilities(computer).grants;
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
    // or writes here, whatever rules or prompt mode would otherwise decide. A
    // granted Computer and a Home SSH host are both machines without a fence;
    // the Home host asks too when the Run read MCP, a Subagent, a Watcher, or
    // another Computer, so a lasting answer cannot run an execution or write
    // after such a read.
    let home_ssh = computer == home && ssh;
    let cross_boundary = crate::bot::computer_access::requires_cross_boundary_card(
        &call.tool,
        granted,
        home_ssh,
        local || ssh,
        tainted,
    );
    let (reason, rule, ambiguous) = if cross_boundary {
        // A Granted SSH Computer joins the cross-boundary guard: the Run read
        // elsewhere, so this execution or write must be confirmed once before
        // it reaches the host. The pivot outranks the ordinary SSH card and
        // can never become a lasting rule.
        (ApprovalReason::CrossComputerPivot, None, false)
    } else if unnamed_ask {
        // The Space cannot judge which Ask rule the path meets, so the card
        // names none and marks the form ambiguous; such a card never lasts.
        // The judged call carries no path, so no lasting scope could be
        // derived from it either.
        (ApprovalReason::Rule, None, true)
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
    } else if forced_secret_fill {
        (ApprovalReason::Review, None, false)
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
        ApprovalReason::Rule => {
            if ssh && call.tool == neha_loop::tools::SHELL {
                // An SSH shell card is either a compound form wider than its
                // first word, or a persistent Ask. A boundary-scoped Allow
                // cannot delete that text Ask, so an "Always allow" here would
                // not take effect. Keep the answer one-time.
                None
            } else {
                lasting_scope_at(judged, judged_cwd, style)
            }
        }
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
        ApprovalReason::FirstScriptRun => lasting_scope_at(judged, judged_cwd, style),
        ApprovalReason::FirstMcpCall => None,
        ApprovalReason::SpaceManagement => None,
        ApprovalReason::Review => None,
        // An Always allow on an SSH Computer writes a rule bound to this Bot,
        // this acting User, and this Computer, so the tool scope is the
        // machine-bound range it persists.
        ApprovalReason::SshAction => lasting_scope_at(judged, judged_cwd, style),
        // The cross-boundary ask is a one-time confirmation for this Run and
        // never becomes a lasting rule.
        ApprovalReason::CrossComputerPivot => None,
    };
    let lasting_scope = if forced_secret_fill {
        None
    } else {
        lasting_scope
    };

    // A card about an SSH Computer records the settings it asks for, so a
    // change while the card waits cannot move the approved action to another
    // directory or host. Every other Computer has a fence that answers for it.
    let ssh_settings = if ssh {
        computer_view.ssh.as_ref().map(|config| {
            log.plane
                .computer
                .ssh_settings_digest(config, &computer_view.workspace)
        })
    } else {
        None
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
        transfer_from,
        cwd: approval_card_cwd(call, base_cwd.as_deref(), style),
        ssh_settings,
        transfer_from_settings,
        auto_review: false,
        dispatched: Dispatched {
            script: identity,
            mcp: None,
            computer: (computer != home).then_some(computer),
        },
    })))
}

/// Resolves the directory an Approval Card should display for one call.
///
/// For `process_start`, an explicit `cwd` argument overrides the Run's base
/// directory (resolved against `base_cwd` when relative) so the User sees the
/// actual folder the process will start in.
fn approval_card_cwd(
    call: &LoopCall,
    base_cwd: Option<&str>,
    style: neha::folder::PathStyle,
) -> Option<String> {
    if call.tool == neha_loop::tools::PROCESS_START
        && let Some(raw) = call
            .arguments
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|cwd| !cwd.is_empty())
    {
        let resolved = crate::bot::approval::resolve_action_path_for(raw, base_cwd, style)
            .or_else(|| crate::bot::approval::action_path_for(raw, style))
            .unwrap_or_else(|| raw.to_owned());
        return Some(resolved);
    }
    base_cwd.map(str::to_owned)
}

/// Returns whether one call of its approval tool matches a stored Ask rule.
///
/// A rule names a Computer and a command or path prefix, so only a rule that
/// covers this exact call holds its review. Reused by the Auto review answer
/// check, where an Ask rule added while the reviewer thought must win.
pub(super) fn explicit_ask_rule_matches(
    state: &State,
    log: &RunLog<'_>,
    run: &crate::state::RunView,
    bot: &crate::state::BotView,
    call: &LoopCall,
) -> bool {
    let home = crate::bot::computer_access::home_computer(run, bot);
    let Ok(computer) =
        crate::bot::computer_access::resolve_tool_target(state, run, bot, &call.arguments)
    else {
        return false;
    };
    let Some(computer_view) = state.computers.get(&computer) else {
        return false;
    };
    let ssh = computer_view.kind == "ssh";
    let style = log.links().path_style(computer);
    let base_cwd: Option<String> = if ssh {
        let workspace = style
            .is_absolute(&computer_view.workspace)
            .then(|| computer_view.workspace.clone());
        if computer == home {
            log.cwd.clone().or(workspace)
        } else {
            workspace
        }
    } else {
        log.cwd.clone()
    };
    let judged_ssh =
        ssh.then(|| crate::bot::approval::ssh_resolved_call(call, base_cwd.as_deref(), style));
    let (judged, _) = match judged_ssh.as_ref() {
        Some(judged) => (&judged.call, judged.path_unnamed),
        None => (call, false),
    };
    let judged_cwd = if ssh { None } else { base_cwd.as_deref() };
    let script = script_call(state, bot.id, call).ok().flatten();
    let approval_tool = neha_loop::tools::approval_tool(&call.tool);
    let tool_rules: Vec<RuleView> = state
        .rules_of(bot.id)
        .into_iter()
        .filter(|rule| rule.user == log.acting && rule.tool == approval_tool)
        .cloned()
        .collect();
    let covering: Vec<RuleView> = tool_rules
        .iter()
        .filter(|rule| match rule.computer.or(rule.app_computer) {
            Some(covered) => covered == computer,
            None => !ssh && computer == home,
        })
        .cloned()
        .collect();
    // Match the planner's ambiguity semantics: a compound command a prefix
    // cannot judge must not be allowed by Auto review when the User added a
    // narrow Ask rule while the reviewer thought.
    let ambiguous_form = if ssh {
        let ssh_guard = log
            .plane
            .computer
            .ssh_read_only_refusal(&call.tool)
            .is_some();
        (ssh_guard && ambiguous_ssh_shell(call))
            || ambiguous_rule_at(judged, &covering, judged_cwd, style)
    } else {
        ambiguous_rule_at(call, &tool_rules, log.cwd.as_deref(), style)
    };
    ambiguous_form
        || covering.iter().any(|rule| {
            rule.effect == RuleEffect::Ask
                && rule_matches_at_for_target(rule, judged, judged_cwd, script.as_ref(), style, ssh)
        })
}

/// Resolves the source of a `transfer_file` and refuses one whose two ends the
/// Run may not touch now.
///
/// The check runs before the card so an Allow once cannot land on a source the
/// daemon will refuse or a destination outside the Bot's write roots. A
/// transfer never widens access: the User grants a folder first and copies
/// inside it. The source it resolves is the one the card records, so dispatch
/// copies from what the User saw even if a Computer is renamed meanwhile.
fn transfer_precheck(
    state: &State,
    log: &RunLog<'_>,
    run: &crate::state::RunView,
    bot: &crate::state::BotView,
    home: Id,
    destination: Id,
    call: &LoopCall,
) -> Result<Id, String> {
    let from_path = call
        .arguments
        .get("from_path")
        .and_then(|value| value.as_str())
        .ok_or_else(|| "transfer_file needs a source path".to_owned())?;
    let to_path = call
        .arguments
        .get("to_path")
        .and_then(|value| value.as_str())
        .ok_or_else(|| "transfer_file needs a destination path".to_owned())?;
    let named = call
        .arguments
        .get("from_computer")
        .and_then(|value| value.as_str());
    let source = crate::bot::computer_access::resolve_named_computer(state, run, bot, named)?;
    if source == destination {
        return Err("transfer_file needs two different Computers".to_owned());
    }
    // A paused Local Computer refuses to read as well as to write: the copy
    // cannot leave a machine whose owner stopped execution, so the precheck
    // refuses before a card can promise the source bytes.
    if let Some(view) = state.computers.get(&source)
        && view.kind == "local"
        && state.effective_local_execution_policy(view) == LocalExecutionPolicy::Disabled
    {
        return Err(format!(
            "execution on {} is paused, so nothing runs there now",
            view.name
        ));
    }
    // A read-only SSH Computer cannot receive a file: no answer could make the
    // host write it, so the check runs before the User is asked.
    if let Some(view) = state.computers.get(&destination)
        && view.kind == "ssh"
        && view.ssh.as_ref().is_some_and(|config| config.read_only)
    {
        return Err(format!(
            "{} is a read-only SSH Computer, so it cannot receive a file",
            view.name
        ));
    }
    if from_path.split(['/', '\\']).any(|part| part == "..")
        || to_path.split(['/', '\\']).any(|part| part == "..")
    {
        return Err("transfer_file does not copy through a parent directory".to_owned());
    }
    // An SSH Computer has no daemon that could wait for a channel: the Run
    // dials it when the copy runs, so an offline-looking status blocks nothing.
    // A Local Computer does wait for its channel, Home or granted alike.
    if state
        .computers
        .get(&source)
        .is_some_and(|view| view.kind == "local")
        && !log.links().online(source)
    {
        return Err("the source Computer is offline, so nothing can be read there now".to_owned());
    }
    if let Some(reason) = log.plane.quota.draining_reason(source) {
        return Err(reason);
    }
    if let Err(error) =
        crate::bot::computer_access::resolve_run_computer_use(state, run, bot, source)
    {
        return Err(error.message().to_owned());
    }

    // A Local Computer runs natively as its owner and an SSH host has no
    // daemon fence: the card is the boundary, and the runtime reads and writes
    // the paths the User approved. No folder Grant gates the copy. Only a
    // Hosted Computer keeps its Workspace write roots.
    let destination_kind = state
        .computers
        .get(&destination)
        .map(|view| view.kind.as_str());
    if destination_kind == Some("hosted") {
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
            return Err(format!(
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
                return Err(format!(
                    "the Bot may not write {to_path} on that Computer; grant the folder before transferring"
                ));
            }
        }
    }
    Ok(source)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use neha::record::{
        ApprovalReason, ApprovalScope, ComputerSharing, LocalExecutionPolicy, RuleEffect,
        SshAuthKind, SshComputerConfig,
    };
    use serde_json::json;

    use super::{ApprovalPlan, plan_approval};
    use crate::bot::run::journal::{PromptParts, RunLog};
    use crate::commands::fixtures::{TestSpace, ask, bot_view, call, run_view};
    use crate::state::{AccessView, BotView, RunStatus, RunView, StateCollections as _};

    /// One Run on an SSH Home Computer, with the rule table a test may fill.
    struct Panel {
        space: TestSpace,
        bot: BotView,
        run: RunView,
        computer: Id,
        /// The User this Run acts for.
        acting: Id,
        /// The directory the Run named, when it named one.
        cwd: Option<String>,
    }

    async fn panel(read_only: bool) -> Panel {
        panel_with("ssh", read_only, None).await
    }

    async fn panel_with(kind: &str, read_only: bool, cwd: Option<&str>) -> Panel {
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
        let ssh = (kind == "ssh").then(|| SshComputerConfig {
            host: "build.example.com".to_owned(),
            port: 22,
            username: "ada".to_owned(),
            host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
            auth_kind: SshAuthKind::PrivateKey,
            read_only,
        });
        let view = crate::entities::recorded_computer(
            computer,
            owner,
            kind.to_owned(),
            "/srv".to_owned(),
            "Build Box".to_owned(),
            ComputerSharing::Shared,
            false,
            ssh,
            None,
            None,
            None,
        )
        .expect("an SSH Computer view");
        {
            let mut state = space.state.write().expect("the Space state");
            state.computers.insert(computer, view);
            state.computer_order.push(computer);
            state
                .chats
                .insert(bot.chat, crate::commands::fixtures::private_chat(&bot));
            state.bots.insert(bot.id, bot.clone());
            state.runs.insert(run.id, run.clone());
            // The panel's default Run came from a Message its acting User
            // wrote: tests about attendance change the origin explicitly.
            state.insert_attended_run(run.id);
        }
        // A Local Computer's actions reach it across a channel, so the policy
        // refuses one that has no live link before any card. These fixtures
        // exercise rules and cards, not the offline guard, so a Local Computer
        // is connected here. An SSH Computer is dialed by this process and
        // needs no link.
        if kind == "local" {
            let (frames, _incoming) = tokio::sync::mpsc::channel(1);
            space.plane.links.connect(
                computer,
                frames,
                crate::computer_link::AccessCapabilities::UNSUPPORTED,
            );
        }

        Panel {
            space,
            bot,
            run,
            computer,
            acting: owner,
            cwd: cwd.map(ToOwned::to_owned),
        }
    }

    impl Panel {
        /// The Run handles one plan reads through.
        fn log(&self) -> RunLog<'_> {
            RunLog {
                plane: self.space.deps().plane.as_ref(),
                deps: self.space.deps(),
                bot: self.bot.id,
                acting: self.acting,
                run: self.run.id,
                chat: self.bot.chat,
                cwd: self.cwd.clone(),
                access: AccessView::default(),
                cards: Arc::new(Mutex::new(HashMap::new())),
                attempted: Arc::new(AtomicBool::new(false)),
                parts: PromptParts {
                    bot_name: "Scout".to_owned(),
                    bot: self.bot.id,
                    chat: self.bot.chat,
                    run: self.run.id,
                    acting: self.acting,
                    skills: String::new(),
                    unavailable_mcps: Vec::new(),
                    prerequisite_evidence: HashMap::new(),
                    runtime: self.space.plane.runtime.clone(),
                },
                history_cursors: Vec::new(),
            }
        }

        fn plan(&self, tool: &str, arguments: serde_json::Value) -> ApprovalPlan {
            let log = self.log();
            let state = self.space.state.read().expect("the Space state");
            plan_approval(&state, &log, &call(tool, arguments)).expect("the plan resolves")
        }

        /// Plans through the async entry point, which reads the record for one
        /// cross-Run `process_write` first.
        async fn plan_async(&self, tool: &str, arguments: serde_json::Value) -> ApprovalPlan {
            let log = self.log();
            super::plan_approval_async(&log, &call(tool, arguments))
                .await
                .expect("the plan resolves")
        }

        /// Adds one granted SSH Computer with the given Workspace and name.
        fn grant_ssh(&self, name: &str, workspace: &str) -> Id {
            let id = Id::new();
            let view = crate::entities::recorded_computer(
                id,
                self.bot.owner,
                "ssh".to_owned(),
                workspace.to_owned(),
                name.to_owned(),
                ComputerSharing::Shared,
                false,
                Some(SshComputerConfig {
                    host: "srv.example.com".to_owned(),
                    port: 22,
                    username: "ada".to_owned(),
                    host_key_fingerprint: "SHA256:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"
                        .to_owned(),
                    auth_kind: SshAuthKind::PrivateKey,
                    read_only: false,
                }),
                None,
                None,
                None,
            )
            .expect("a granted SSH Computer view");
            {
                let mut state = self.space.state.write().expect("the Space state");
                state.computers.insert(id, view);
                state.computer_order.push(id);
                state.insert_computer_grant((id, self.bot.id));
            }
            id
        }

        /// Adds one granted Local Computer with the given Workspace and name.
        fn grant_local(&self, name: &str, workspace: &str) -> Id {
            let id = Id::new();
            let view = crate::entities::recorded_computer(
                id,
                self.bot.owner,
                "local".to_owned(),
                workspace.to_owned(),
                name.to_owned(),
                ComputerSharing::Shared,
                false,
                None,
                None,
                None,
                None,
            )
            .expect("a granted Local Computer view");
            {
                let mut state = self.space.state.write().expect("the Space state");
                state.computers.insert(id, view);
                state.computer_order.push(id);
                state.insert_computer_grant((id, self.bot.id));
            }
            let (frames, _incoming) = tokio::sync::mpsc::channel(1);
            self.space.plane.links.connect(
                id,
                frames,
                crate::computer_link::AccessCapabilities::UNSUPPORTED,
            );
            id
        }

        /// Records a lasting first-use answer on the Home Computer.
        fn allow_first_use(&self) {
            let mut state = self.space.state.write().expect("the Space state");
            state.insert_first_use_allowed((self.bot.id, self.bot.owner, self.computer));
        }

        /// Records one explicit execution policy for the Home Computer.
        fn set_policy(&self, policy: LocalExecutionPolicy) {
            let mut state = self.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&self.computer)
                .expect("the Home Computer")
                .execution_policy = Some(policy);
        }

        /// Makes this Run act for another User.
        fn set_acting(&mut self, acting: Id) {
            self.acting = acting;
            let mut state = self.space.state.write().expect("the Space state");
            state.runs.get_mut(&self.run.id).expect("the Run").acting = acting;
        }

        /// Moves this Run into a private Group with the given second User, or
        /// makes the Group public.
        fn move_to_group(&self, owner: Id, second: Option<Id>, public: bool) -> Id {
            let group = Id::new();
            let mut members = vec![json!({"member": {"kind": "bot", "id": self.bot.id}})];
            if let Some(second) = second {
                members.push(json!({"member": {"kind": "user", "id": second}}));
            }
            let view: crate::state::GroupView = serde_json::from_value(json!({
                "id": group,
                "owner": owner,
                "name": "Solo",
                "members": members,
                "everyone": if public { Some("read") } else { None },
            }))
            .expect("a Group view");
            let mut state = self.space.state.write().expect("the Space state");
            state.groups.insert(group, view);
            state.runs.get_mut(&self.run.id).expect("the Run").chat = group;
            group
        }

        /// Adds one second User to a Group this Run works in.
        fn add_group_member(&self, group: Id, _owner: Id, member: Id) {
            let mut state = self.space.state.write().expect("the Space state");
            state
                .groups
                .get_mut(&group)
                .expect("the Group")
                .members
                .push(
                    serde_json::from_value(json!({"member": {"kind": "user", "id": member}}))
                        .expect("a Group member"),
                );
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

    /// Writes one rule a record wrote before Computers were named.
    fn write_unbound_rule(panel: &Panel, effect: RuleEffect, prefix: &str) {
        let mut rule = ask("shell", Some(prefix), None);
        rule.effect = effect;
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        assert_eq!(rule.computer, None);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
    }

    /// Writes one lasting path rule bound to `computer`, returning its id.
    fn write_path_rule(panel: &Panel, computer: Id, effect: RuleEffect, prefix: &str) -> Id {
        write_path_rule_for(panel, "write_file", computer, effect, prefix)
    }

    /// Writes one lasting path rule for `tool` bound to `computer`, returning
    /// its id.
    fn write_path_rule_for(
        panel: &Panel,
        tool: &str,
        computer: Id,
        effect: RuleEffect,
        prefix: &str,
    ) -> Id {
        let mut rule = ask(tool, None, Some(prefix));
        rule.effect = effect;
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        rule.computer = Some(computer);
        let id = rule.rule;
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
        id
    }

    /// Writes one lasting whole-tool rule bound to `computer`, returning its id.
    fn write_tool_rule(panel: &Panel, computer: Id, effect: RuleEffect) -> Id {
        write_tool_rule_for(panel, "write_file", computer, effect)
    }

    /// Writes one lasting whole-tool rule for `tool` bound to `computer`,
    /// returning its id.
    fn write_tool_rule_for(panel: &Panel, tool: &str, computer: Id, effect: RuleEffect) -> Id {
        let mut rule = ask(tool, None, None);
        rule.effect = effect;
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        rule.computer = Some(computer);
        let id = rule.rule;
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
        id
    }

    /// Writes one lasting shell rule bound to `computer`.
    fn write_shell_rule_for(panel: &Panel, computer: Id, effect: RuleEffect, prefix: &str) {
        let mut rule = ask("shell", Some(prefix), None);
        rule.effect = effect;
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        rule.computer = Some(computer);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
    }

    /// Records one finished Computer action the Run read: a shell or file read
    /// on the Home Computer when `server` is `None`, and an MCP answer
    /// otherwise.
    fn record_action(panel: &Panel, tool: &str, server: Option<Id>) {
        let mut state = panel.space.state.write().expect("the Space state");
        state
            .runs
            .get_mut(&panel.run.id)
            .expect("the Run")
            .actions
            .push(crate::state::ActionView {
                id: Id::new(),
                step: 1,
                tool: tool.to_owned(),
                arguments: json!({}),
                server,
                computer: None,
                skill: None,
                script: None,
                script_sha256: None,
                finished: true,
                status: neha::record::ActionStatus::Succeeded,
                output: String::new(),
                shell: None,
                truncated: false,
                omitted_bytes: 0,
                error: None,
                image: None,
            });
    }

    /// Records one parent reply that consumed the delivery of a Subagent Run
    /// with the given durable taint.
    fn consume_delivery(panel: &Panel, tainted: bool) {
        let mut child = run_view(None);
        child.id = Id::new();
        child.bot = panel.bot.id;
        child.chat = panel.bot.chat;
        child.acting = panel.bot.owner;
        child.subagent = Some(Id::new());
        child.status = RunStatus::Succeeded;
        child.tainted = Some(tainted);
        let mut state = panel.space.state.write().expect("the Space state");
        state.runs.insert(child.id, child.clone());
        state.replies.insert(
            panel.run.id,
            vec![neha::record::RunReply {
                run: panel.run.id,
                step: 1,
                consumed_steers: Vec::new(),
                content: None,
                calls: Vec::new(),
                usage: None,
                decision: None,
                consumed_deliveries: vec![child.id],
            }],
        );
    }

    /// Records one `subagent_list` detail answer with the given durable taint.
    fn read_subagent_detail(panel: &Panel, tainted: bool) {
        let detail = neha::record::RecordedCall {
            call: "detail-call".to_owned(),
            tool: neha_loop::tools::SUBAGENT_LIST.to_owned(),
            server: None,
            model_name: None,
            arguments: json!({"subagent": "00000000-0000-0000-0000-000000000000"}),
            refused: None,
        };
        let answer = json!({
            "subagent": "00000000-0000-0000-0000-000000000000",
            "output": "the child found 42",
            "tainted": tainted,
        })
        .to_string();
        let mut state = panel.space.state.write().expect("the Space state");
        state
            .subagent_answers
            .insert((panel.run.id, 1, detail.call.clone()), answer);
        state.replies.insert(
            panel.run.id,
            vec![neha::record::RunReply {
                run: panel.run.id,
                step: 1,
                consumed_steers: Vec::new(),
                content: None,
                calls: vec![detail],
                usage: None,
                decision: None,
                consumed_deliveries: Vec::new(),
            }],
        );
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

    #[tokio::test]
    async fn an_unbound_allow_rule_never_covers_an_ssh_home() {
        let panel = panel(false).await;
        write_unbound_rule(&panel, RuleEffect::Allow, "make");

        // A rule written before Computers were named covers a Local Home only.
        // SSH has no fence such a rule could consent to, so the command still
        // asks its own card.
        match panel.plan("shell", json!({"command": "make all"})) {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::SshAction),
            _ => panic!("an unbound Allow rule must not cover an SSH action"),
        }

        // The same rule on a Local Home keeps its ordinary meaning.
        let local = panel_with("local", false, None).await;
        write_unbound_rule(&local, RuleEffect::Allow, "make");
        local.allow_first_use();
        assert!(
            matches!(
                local.plan("shell", json!({"command": "make all"})),
                ApprovalPlan::Allow(_)
            ),
            "an unbound rule still covers a Local Home"
        );
    }

    #[tokio::test]
    async fn a_granted_ssh_card_and_its_scope_use_the_targets_workspace() {
        let panel = panel_with("ssh", false, Some("/work")).await;
        let granted = panel.grant_ssh("Web Box", "/srv");

        match panel.plan(
            "write_file",
            json!({"path": "report.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.computer, granted);
                assert_eq!(card.reason, ApprovalReason::SshAction);
                assert_eq!(
                    card.cwd.as_deref(),
                    Some("/srv"),
                    "the card names the target's directory, not the Run's"
                );
                assert_eq!(
                    card.lasting_scope,
                    Some(ApprovalScope::Files {
                        path: "/srv".to_owned()
                    }),
                    "the lasting scope is the target's own directory"
                );
            }
            _ => panic!("a writable SSH write asks before it runs"),
        }
    }

    #[tokio::test]
    async fn an_ssh_allow_rule_cannot_be_escaped_with_a_parent_directory() {
        let panel = panel_with("ssh", false, Some("/work")).await;
        let granted = panel.grant_ssh("Web Box", "/srv/app");

        // A relative path the host can name resolves to its absolute target,
        // so the card and the lasting scope name the directory the write lands
        // in, never the relative root `.`.
        match panel.plan(
            "write_file",
            json!({"path": "config.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.cwd.as_deref(), Some("/srv/app"));
                assert_eq!(
                    card.lasting_scope,
                    Some(ApprovalScope::Files {
                        path: "/srv/app".to_owned()
                    })
                );
            }
            _ => panic!("a writable SSH write asks before it runs"),
        }

        write_path_rule(&panel, granted, RuleEffect::Allow, "/srv/app");
        write_path_rule(&panel, granted, RuleEffect::Allow, "/srv");

        assert!(
            matches!(
                panel.plan(
                    "write_file",
                    json!({"path": "config.txt", "computer": "Web Box"}),
                ),
                ApprovalPlan::Allow(_)
            ),
            "the lasting rule covers a file inside the target's Workspace"
        );

        // The host folds `..` to `/srv/report.txt`, which the `/srv` rule used
        // to cover. A path with a `..` component cannot be named, so no Allow
        // rule matches it and the card offers no Always allow.
        match panel.plan(
            "write_file",
            json!({"path": "../report.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(
                    card.reason,
                    ApprovalReason::SshAction,
                    "a parent directory that leaves the rule's folder asks again"
                );
                assert_eq!(
                    card.lasting_scope, None,
                    "a `..` path must not become a lasting scope"
                );
            }
            _ => panic!("a `..` escape must not run under the rule"),
        }

        // An absolute `..` is no more nameable: the host would fold it to
        // `/srv/x` too, which the `/srv` rule used to cover.
        match panel.plan(
            "write_file",
            json!({"path": "/srv/app/../x", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::SshAction);
                assert_eq!(card.lasting_scope, None);
            }
            _ => panic!("an absolute `..` must not run under the rule"),
        }
    }

    #[tokio::test]
    async fn a_local_home_keeps_its_own_reading_of_a_parent_path() {
        let local = panel_with("local", false, None).await;
        local.allow_first_use();
        write_path_rule(&local, local.computer, RuleEffect::Allow, ".");

        // Every other Computer keeps the baseline reading of a path: the
        // machine's own fence, not the Approval card, judges a write that
        // climbs out of the Workspace.
        assert!(
            matches!(
                local.plan("write_file", json!({"path": "../secrets.txt"})),
                ApprovalPlan::Allow(_)
            ),
            "a Local Home is unchanged by the SSH path folding"
        );
    }

    #[tokio::test]
    async fn an_ssh_target_without_a_base_directory_offers_no_lasting_scope() {
        let panel = panel(false).await;
        let granted = panel.grant_ssh("Web Box", "");

        match panel.plan(
            "write_file",
            json!({"path": "report.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.computer, granted);
                assert_eq!(card.cwd, None);
                assert_eq!(
                    card.lasting_scope, None,
                    "no base directory means no lasting scope, only Allow once"
                );
            }
            _ => panic!("a writable SSH write asks before it runs"),
        }

        // A path rule, even the relative root `.`, cannot judge a path the
        // Space cannot name, so it never covers a `..` escape.
        write_path_rule(&panel, granted, RuleEffect::Allow, ".");
        match panel.plan(
            "write_file",
            json!({"path": "../secrets.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::SshAction),
            _ => panic!("a relative rule must not cover a path with no base directory"),
        }

        // A whole-tool rule names no prefix, but a relative path with no base
        // directory still names no target a rule could approve: the card keeps
        // its one-time answer.
        write_tool_rule(&panel, granted, RuleEffect::Allow);
        match panel.plan(
            "write_file",
            json!({"path": "report.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(
                    card.reason,
                    ApprovalReason::SshAction,
                    "an unnameable path must not match a whole-tool Allow rule"
                );
                assert_eq!(card.lasting_scope, None);
            }
            _ => panic!("a whole-tool Allow rule must not cover an unnameable path"),
        }

        // An explicit Ask rule is the User's own boundary, so it still matches
        // the tool and keeps its ordinary rule card.
        write_tool_rule(&panel, granted, RuleEffect::Ask);
        match panel.plan(
            "write_file",
            json!({"path": "report.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => assert_eq!(
                card.reason,
                ApprovalReason::Rule,
                "an explicit Ask rule still asks for itself"
            ),
            _ => panic!("an explicit Ask rule must keep its card"),
        }
    }

    #[tokio::test]
    async fn an_ssh_card_seals_the_target_settings_it_was_planned_for() {
        let panel = panel(false).await;
        let expected = {
            let state = panel.space.state.read().expect("the Space state");
            let view = state
                .computers
                .get(&panel.computer)
                .expect("the Home Computer");
            let config = view.ssh.as_ref().expect("an SSH Computer's settings");
            crate::ssh::settings_digest(config, &view.workspace)
        };
        match panel.plan("shell", json!({"command": "pwd"})) {
            ApprovalPlan::Wait(card) => assert_eq!(
                card.ssh_settings.as_deref(),
                Some(expected.as_str()),
                "the card records the SSH settings the User is asked about"
            ),
            _ => panic!("an SSH execution asks before it runs"),
        }

        // A Local Computer's card carries no SSH settings: its daemon's fence,
        // not an SSH digest, answers for the machine.
        let local = panel_with("local", false, None).await;
        match local.plan("shell", json!({"command": "pwd"})) {
            ApprovalPlan::Wait(card) => assert_eq!(
                card.ssh_settings, None,
                "a Local Computer's card seals no SSH settings"
            ),
            _ => panic!("the first use of a Local Computer asks"),
        }
    }

    #[tokio::test]
    async fn a_relative_ssh_workspace_is_no_approval_base() {
        let panel = panel(false).await;
        let granted = panel.grant_ssh("Dot Box", ".");

        // A relative Workspace is where the host starts the action, not an
        // absolute directory the Space could judge a path under, so the card
        // cannot offer an Always allow.
        match panel.plan(
            "write_file",
            json!({"path": "config.txt", "computer": "Dot Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.computer, granted);
                assert_eq!(card.cwd, None, "a relative Workspace is no known base");
                assert_eq!(card.lasting_scope, None);
            }
            _ => panic!("a writable SSH write asks before it runs"),
        }

        // Neither a path rule nor a whole-tool rule may approve a target the
        // Space cannot name.
        write_path_rule(&panel, granted, RuleEffect::Allow, ".");
        write_path_rule(&panel, granted, RuleEffect::Allow, "/");
        write_tool_rule(&panel, granted, RuleEffect::Allow);
        match panel.plan(
            "write_file",
            json!({"path": "config.txt", "computer": "Dot Box"}),
        ) {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::SshAction),
            _ => panic!("no Allow rule may cover a relative path with no absolute base"),
        }
    }

    #[tokio::test]
    async fn an_unnameable_ssh_path_still_answers_an_explicit_ask_rule() {
        let panel = panel_with("ssh", false, Some("/work")).await;
        let granted = panel.grant_ssh("Web Box", "/srv/app");

        // An Ask rule bound to another Computer is not this target's boundary,
        // so the ordinary SSH behaviour stands: the read runs and the write
        // asks its own card.
        let mut elsewhere = ask("read_file", None, Some("/srv/private"));
        elsewhere.effect = RuleEffect::Ask;
        elsewhere.bot = panel.bot.id;
        elsewhere.user = panel.bot.owner;
        elsewhere.computer = Some(panel.computer);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(elsewhere);
        assert!(
            matches!(
                panel.plan(
                    "read_file",
                    json!({"path": "../private/notes", "computer": "Web Box"}),
                ),
                ApprovalPlan::Allow(_)
            ),
            "an Ask rule for another Computer leaves the read allowed"
        );
        assert!(
            matches!(
                panel.plan(
                    "write_file",
                    json!({"path": "../private/notes", "content": "x", "computer": "Web Box"}),
                ),
                ApprovalPlan::Wait(card) if card.reason == ApprovalReason::SshAction
            ),
            "an Ask rule for another Computer leaves the write its own card"
        );

        // A prefix Ask rule covers each tool on this Computer. The path
        // defeats the prefix comparison, so the call must still ask. The
        // Space cannot judge which rule the path meets, so the card names
        // none of them and marks the form ambiguous; it never lasts.
        for (tool, arguments) in [
            (
                "read_file",
                json!({"path": "../private/notes", "computer": "Web Box"}),
            ),
            (
                "write_file",
                json!({"path": "../private/notes", "content": "x", "computer": "Web Box"}),
            ),
        ] {
            write_path_rule_for(&panel, tool, granted, RuleEffect::Ask, "/srv/private");
            match panel.plan(tool, arguments) {
                ApprovalPlan::Wait(card) => {
                    assert_eq!(
                        card.reason,
                        ApprovalReason::Rule,
                        "{tool}: the User's Ask rule still asks"
                    );
                    assert_eq!(
                        card.rule, None,
                        "{tool}: the card names no rule the path could not be judged against"
                    );
                    assert!(
                        card.ambiguous,
                        "{tool}: the prefix could not judge the unnamed path"
                    );
                    assert_eq!(
                        card.lasting_scope, None,
                        "{tool}: an unnameable path becomes no lasting scope"
                    );
                }
                _ => panic!("{tool} on an unnameable SSH path must ask the User's Ask rule"),
            }
        }
    }

    #[tokio::test]
    async fn a_transfer_card_records_the_source_its_precheck_resolved() {
        let panel = panel(false).await;
        let granted = panel.grant_ssh("Web Box", "/srv");

        match panel.plan(
            "transfer_file",
            json!({"from_computer": "Web Box", "from_path": "notes.txt", "to_path": "notes.txt"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(
                    card.transfer_from,
                    Some(granted),
                    "the card records the source its precheck resolved"
                );
                assert_eq!(card.reason, ApprovalReason::CrossComputerPivot);
            }
            ApprovalPlan::Refuse(reason) => panic!("the copy asks instead: {reason}"),
            ApprovalPlan::Allow(_) => panic!("a transfer always asks"),
        }
    }

    #[tokio::test]
    async fn a_transfer_card_seals_the_source_settings_it_was_planned_for() {
        let panel = panel(false).await;
        let granted = panel.grant_ssh("Web Box", "/srv");
        let expected = {
            let state = panel.space.state.read().expect("the Space state");
            let view = state.computers.get(&granted).expect("the granted Computer");
            let config = view.ssh.as_ref().expect("an SSH Computer's settings");
            crate::ssh::settings_digest(config, &view.workspace)
        };

        match panel.plan(
            "transfer_file",
            json!({"from_computer": "Web Box", "from_path": "notes.txt", "to_path": "notes.txt"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(
                    card.transfer_from,
                    Some(granted),
                    "the card records the source its precheck resolved"
                );
                assert_eq!(
                    card.transfer_from_settings.as_deref(),
                    Some(expected.as_str()),
                    "the card records the source SSH settings the User is asked about"
                );
                assert!(
                    card.ssh_settings.is_some(),
                    "the card still records the target Computer's settings"
                );
            }
            ApprovalPlan::Refuse(reason) => panic!("the copy asks instead: {reason}"),
            ApprovalPlan::Allow(_) => panic!("a transfer always asks"),
        }

        // A Local source has no SSH settings: its own fence answers for it, and
        // only the target end carries a digest.
        let local = panel_with("local", false, None).await;
        let target = local.grant_ssh("Web Box", "/srv");
        match local.plan(
            "transfer_file",
            json!({"from_path": "notes.txt", "to_computer": "Web Box", "to_path": "notes.txt"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.computer, target);
                assert_eq!(card.transfer_from, Some(local.computer));
                assert_eq!(
                    card.transfer_from_settings, None,
                    "a Local source seals no SSH settings"
                );
                assert!(
                    card.ssh_settings.is_some(),
                    "the SSH target still records its settings"
                );
            }
            ApprovalPlan::Refuse(reason) => panic!("the copy asks instead: {reason}"),
            ApprovalPlan::Allow(_) => panic!("a transfer always asks"),
        }
    }

    #[tokio::test]
    async fn a_local_transfer_card_records_and_seals_its_source() {
        // Local → Local: the destination is the Local Home Computer and the
        // source is a granted Local Computer. Every Local card path carries
        // the resolved source, so resume can recheck a pause and dispatch
        // cannot follow a rename.
        let panel = panel_with("local", false, None).await;
        let source = panel.grant_local("Laptop", "/home/ada/laptop");
        for with_ask_rule in [false, true] {
            if with_ask_rule {
                write_tool_rule_for(&panel, "transfer_file", panel.computer, RuleEffect::Ask);
            }
            match panel.plan(
                "transfer_file",
                json!({
                    "from_computer": "Laptop",
                    "from_path": "notes.txt",
                    "to_path": "notes.txt",
                }),
            ) {
                ApprovalPlan::Wait(card) => {
                    assert_eq!(card.computer, panel.computer);
                    assert_eq!(card.transfer_from, Some(source));
                    assert_eq!(
                        card.transfer_from_settings, None,
                        "a Local source seals no SSH settings"
                    );
                    if with_ask_rule {
                        assert_eq!(card.reason, ApprovalReason::Rule);
                    } else {
                        assert_eq!(card.reason, ApprovalReason::CrossComputerPivot);
                    }
                }
                ApprovalPlan::Refuse(reason) => panic!("the copy asks instead: {reason}"),
                ApprovalPlan::Allow(_) => panic!("a Local to Local copy always asks"),
            }
        }

        // SSH → Local: the Local destination card seals the SSH source's
        // settings too, so moving the source while the card waits refuses it.
        let panel = panel_with("local", false, None).await;
        let source = panel.grant_ssh("Web Box", "/srv");
        let expected = {
            let state = panel.space.state.read().expect("the Space state");
            let view = state.computers.get(&source).expect("the granted Computer");
            let config = view.ssh.as_ref().expect("an SSH Computer's settings");
            crate::ssh::settings_digest(config, &view.workspace)
        };
        match panel.plan(
            "transfer_file",
            json!({
                "from_computer": "Web Box",
                "from_path": "notes.txt",
                "to_path": "notes.txt",
            }),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.computer, panel.computer);
                assert_eq!(card.transfer_from, Some(source));
                assert_eq!(
                    card.transfer_from_settings.as_deref(),
                    Some(expected.as_str()),
                    "the Local destination card records the source SSH settings"
                );
                assert_eq!(card.ssh_settings, None);
                assert_eq!(card.reason, ApprovalReason::CrossComputerPivot);
            }
            ApprovalPlan::Refuse(reason) => panic!("the copy asks instead: {reason}"),
            ApprovalPlan::Allow(_) => panic!("an SSH to Local copy always asks"),
        }
    }

    #[tokio::test]
    async fn an_ssh_allow_rule_never_covers_a_compound_shell() {
        let panel = panel(false).await;
        write_rule(&panel, RuleEffect::Allow, "ls");

        assert!(
            matches!(
                panel.plan("shell", json!({"command": "ls /var/log"})),
                ApprovalPlan::Allow(_)
            ),
            "the rule still covers the plain command it was answered for"
        );
        for command in [
            "ls /var/log && id",
            "ls; id",
            "ls\nid",
            "ls $(id)",
            "ls /var/log > /tmp/out",
        ] {
            match panel.plan("shell", json!({"command": command})) {
                ApprovalPlan::Wait(card) => {
                    assert!(
                        card.ambiguous,
                        "{command:?}: the SSH guard marks the compound form"
                    );
                    assert_eq!(
                        card.lasting_scope, None,
                        "{command:?}: a compound form must not become an Always allow"
                    );
                }
                _ => panic!("{command:?} must ask on an SSH host"),
            }
        }

        // A command word ends where whitespace begins, so `ls` is no prefix of
        // `lsof`: the longer command asks its own SSH card rather than running
        // under the rule.
        match panel.plan("shell", json!({"command": "lsof"})) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::SshAction);
                assert_eq!(card.rule, None, "the ls rule must not match lsof");
            }
            _ => panic!("lsof must not run under an ls rule"),
        }
    }

    #[tokio::test]
    async fn a_tainted_subagent_delivery_forces_the_pivot_on_a_granted_ssh() {
        let panel = panel(false).await;
        let granted = panel.grant_ssh("Web Box", "/srv");
        write_shell_rule_for(&panel, granted, RuleEffect::Allow, "ls");
        consume_delivery(&panel, true);

        match panel.plan(
            "shell",
            json!({"command": "ls /srv", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::CrossComputerPivot);
                assert_eq!(card.rule, None, "the pivot outranks the lasting rule");
                assert_eq!(card.lasting_scope, None, "the pivot answers once");
            }
            _ => panic!("a tainted delivery forces the pivot on a granted SSH host"),
        }
    }

    #[tokio::test]
    async fn a_home_ssh_ignores_a_lasting_allow_after_an_mcp_read() {
        let panel = panel(false).await;
        write_rule(&panel, RuleEffect::Allow, "pwd");

        // The Run's own shell output on the host is not content from outside
        // it, so the lasting rule keeps its ordinary meaning.
        record_action(&panel, "shell", None);
        assert!(
            matches!(
                panel.plan("shell", json!({"command": "pwd"})),
                ApprovalPlan::Allow(_)
            ),
            "a Home SSH host's own read does not taint itself"
        );

        // An MCP answer is content the Home SSH host never produced.
        record_action(&panel, "search", Some(Id::new()));
        match panel.plan("shell", json!({"command": "pwd"})) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::CrossComputerPivot);
                assert_eq!(card.rule, None, "the lasting rule must not answer it");
                assert_eq!(card.lasting_scope, None, "the card answers once");
            }
            _ => panic!("an MCP read forces the one-time card on the Home SSH host"),
        }
        assert!(
            matches!(
                panel.plan("read_file", json!({"path": "notes.txt"})),
                ApprovalPlan::Allow(_)
            ),
            "an outside read still leaves ordinary reads alone"
        );
    }

    #[tokio::test]
    async fn a_tainted_subagent_read_forces_a_one_time_card_on_a_home_ssh() {
        let clean = panel(false).await;
        write_rule(&clean, RuleEffect::Allow, "ls");
        read_subagent_detail(&clean, false);
        assert!(
            matches!(
                clean.plan("shell", json!({"command": "ls /var/log"})),
                ApprovalPlan::Allow(_)
            ),
            "a clean detail read leaves the lasting rule in charge"
        );

        let tainted = panel(false).await;
        write_rule(&tainted, RuleEffect::Allow, "ls");
        read_subagent_detail(&tainted, true);
        match tainted.plan("shell", json!({"command": "ls /var/log"})) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::CrossComputerPivot);
                assert_eq!(card.rule, None, "the lasting rule must not answer it");
                assert_eq!(card.lasting_scope, None, "the card answers once");
            }
            _ => panic!("a tainted detail read forces the one-time card on a Home SSH host"),
        }
    }

    #[tokio::test]
    async fn a_tainted_parents_subagent_forces_cross_computer_pivot() {
        let panel = panel(false).await;
        write_rule(&panel, RuleEffect::Allow, "ls");
        let parent_id = Id::new();
        {
            let mut state = panel.space.state.write().unwrap();
            let mut parent = state.runs[&panel.run.id].clone();
            parent.id = parent_id;
            parent.actions.push(crate::state::ActionView {
                id: Id::new(),
                step: 1,
                tool: "search".to_owned(),
                arguments: json!({}),
                server: Some(Id::new()),
                computer: None,
                skill: None,
                script: None,
                script_sha256: None,
                finished: true,
                status: neha::record::ActionStatus::Succeeded,
                output: String::new(),
                shell: None,
                truncated: false,
                omitted_bytes: 0,
                error: None,
                image: None,
            });
            state.runs.insert(parent_id, parent);
            let child = state.runs.get_mut(&panel.run.id).unwrap();
            child.origin = neha::record::RunOrigin::Subagent;
            child.subagent = Some(Id::new());
            child.subagent_parent = Some(parent_id);
        }
        match panel.plan("shell", json!({"command": "ls /var/log"})) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::CrossComputerPivot);
                assert_eq!(card.rule, None, "the pivot outranks the lasting rule");
                assert_eq!(card.lasting_scope, None, "the pivot answers once");
            }
            _ => panic!("a tainted parent's Subagent must not bypass CrossComputerPivot"),
        }
    }

    #[tokio::test]
    async fn process_start_approval_card_shows_resolved_cwd_and_command_summary() {
        let local = panel_with("local", false, Some("/safe/dir")).await;
        let abs_args = json!({"command": "codex exec fix", "cwd": "/other/repo"});
        match local.plan(neha_loop::tools::PROCESS_START, abs_args.clone()) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.cwd.as_deref(), Some("/other/repo"));
                let abs_call = neha_loop::RecordedCall {
                    call: "c-abs".to_owned(),
                    tool: neha_loop::tools::PROCESS_START.to_owned(),
                    arguments: abs_args,
                    ..neha_loop::RecordedCall::default()
                };
                let summary =
                    super::super::approval_summary(&abs_call, card.cwd.as_deref(), card.path_style);
                assert!(summary.contains("codex exec fix"), "{summary}");
                assert!(summary.contains("/other/repo"), "{summary}");
                assert!(!summary.contains("/safe/dir"), "{summary}");
            }
            _ => panic!("expected Wait card for process_start with absolute cwd"),
        }

        match local.plan(
            neha_loop::tools::PROCESS_START,
            json!({"command": "git status", "cwd": "worktrees/feat"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.cwd.as_deref(), Some("/safe/dir/worktrees/feat"));
            }
            _ => panic!("expected Wait card for process_start with relative cwd"),
        }

        // A v16 daemon refuses `process_read` with `wait_for_exit: true` before approval.
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        local.space.plane.links.connect_with_version(
            local.computer,
            tx,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::PROCESS_CWD_WAIT_VERSION - 1,
            None,
        );
        match local.plan(
            neha_loop::tools::PROCESS_READ,
            json!({"session_id": "s1", "wait_for_exit": true}),
        ) {
            ApprovalPlan::Refuse(reason) => assert!(reason.contains("wait_for_exit"), "{reason}"),
            _ => panic!("expected Refuse on v16 wait_for_exit"),
        }
    }

    /// A write the User already denied is refused by the deterministic plan
    /// before the async entry point could consult a reviewer model.
    #[tokio::test]
    async fn a_denied_process_write_is_refused_before_any_reviewer() {
        use neha::record::RunOrigin;

        let panel = panel_with("local", false, None).await;
        let arguments = json!({"session": "bg-1", "input": "rm -rf /"});
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .runs
                .get_mut(&panel.run.id)
                .expect("the run is projected")
                .origin = RunOrigin::ProcessEvent;
            state.run_denied_calls.insert(
                panel.run.id,
                vec![crate::state::DeniedCallKey {
                    tool: neha_loop::tools::PROCESS_WRITE.to_owned(),
                    server: None,
                    arguments: arguments.clone(),
                }],
            );
        }
        match panel
            .plan_async(neha_loop::tools::PROCESS_WRITE, arguments)
            .await
        {
            ApprovalPlan::Refuse(reason) => {
                assert!(reason.contains("already tried this action"), "{reason}");
            }
            _ => panic!("a denied write is refused, never reviewed again"),
        }
    }

    /// An older daemon is refused for a background field even when only
    /// `watch_max_secs` names one, while JSON `null` fields stay absent.
    #[tokio::test]
    async fn a_v17_computer_refuses_watch_max_secs_and_ignores_json_nulls() {
        let local = panel_with("local", false, None).await;
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        local.space.plane.links.connect_with_version(
            local.computer,
            tx,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::PROCESS_CWD_WAIT_VERSION,
            None,
        );
        // A tool that serializes its absent fields as `null` still starts a
        // plain process: the v17 gate judges presence, not the key.
        if let ApprovalPlan::Refuse(reason) = local.plan(
            neha_loop::tools::PROCESS_START,
            json!({
                "command": "ls",
                "label": null,
                "notify_on_exit": null,
                "watch_idle_secs": null,
                "watch_max_secs": null,
            }),
        ) {
            assert!(
                !reason.contains("persistent background"),
                "JSON nulls are not a background request: {reason}"
            );
        }
        // The maximum watch alone still arms a watch, which the older daemon
        // cannot represent.
        match local.plan(
            neha_loop::tools::PROCESS_START,
            json!({"command": "ls", "watch_max_secs": 600}),
        ) {
            ApprovalPlan::Refuse(reason) => assert!(
                reason.contains("persistent background process sessions"),
                "the refusal names the missing capability: {reason}"
            ),
            _ => panic!("a watch_max_secs asks for a background capability"),
        }
    }

    /// A later Run writing into a background process another Run started on a
    /// Local Computer asks the Group first-use question again: the earlier
    /// answer covered only the starting Run.
    #[tokio::test]
    async fn a_later_run_writing_a_background_process_asks_first_use_again() {
        use neha::record::RunOrigin;

        let panel = panel_with("local", false, None).await;
        let row = crate::store::background::BackgroundProcessRow {
            computer_id: panel.computer,
            session_id: "bg-1".to_owned(),
            bot_id: panel.bot.id,
            chat_id: panel.bot.chat,
            thread_id: None,
            origin_message_id: Id::new(),
            acting_user_id: panel.bot.owner,
            owner_key: crate::bot::process_events::owner_key(panel.bot.chat, None, panel.bot.owner),
            label: String::new(),
            command_summary: "sleep 30".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: false,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: crate::store::background::BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 0,
            updated_at: 0,
            exited_at: None,
            expires_at: None,
        };
        panel
            .space
            .plane
            .store
            .insert_background_process(row)
            .await
            .unwrap();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .runs
                .get_mut(&panel.run.id)
                .expect("the run is projected")
                .origin = RunOrigin::ProcessEvent;
        }
        match panel
            .plan_async(
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "input": "make install\n"}),
            )
            .await
        {
            ApprovalPlan::Wait(card) => assert_eq!(
                card.reason,
                neha::record::ApprovalReason::FirstUseLocal,
                "the human's first-use answer is asked again for this Run"
            ),
            _ => panic!("expected a first-use card"),
        }
        // A signal is a write into the same terminal even with no input text.
        match panel
            .plan_async(
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "signal": "interrupt"}),
            )
            .await
        {
            ApprovalPlan::Wait(card) => assert_eq!(
                card.reason,
                neha::record::ApprovalReason::FirstUseLocal,
                "a signal asks the human first too"
            ),
            _ => panic!("expected a first-use card for a signal"),
        }
    }

    /// Records one approval mode for the panel's acting User.
    fn set_mode(panel: &Panel, mode: neha::record::ApprovalMode) {
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .approval_modes
            .insert(panel.acting, mode);
    }

    /// Returns the card one plan waits for, or panics with the actual plan.
    fn wait_card(plan: ApprovalPlan) -> Box<super::ApprovalCard> {
        match plan {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("expected an approval card"),
        }
    }

    #[tokio::test]
    async fn an_allow_policy_runs_owner_actions_in_a_solo_chat_without_a_card() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);

        assert!(matches!(
            panel.plan("read_file", json!({"path": "notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan(
                "write_file",
                json!({"path": "notes.txt", "content": "done"})
            ),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan("shell", json!({"command": "cargo test"})),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn ask_first_asks_once_and_then_runs_the_machine_cleanly() {
        let panel = panel_with("local", false, None).await;

        let card = wait_card(panel.plan("read_file", json!({"path": "notes.txt"})));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert_eq!(
            card.lasting_scope,
            Some(ApprovalScope::LocalComputer {
                computer: panel.computer
            }),
            "the machine owner is offered the all-my-Bots answer"
        );

        panel.allow_first_use();
        assert!(matches!(
            panel.plan("read_file", json!({"path": "notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan(
                "write_file",
                json!({"path": "notes.txt", "content": "done"})
            ),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn ask_every_runs_reads_and_asks_for_mutations() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::AskEvery);

        assert!(matches!(
            panel.plan("read_file", json!({"path": "notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan("list_files", json!({"path": "."})),
            ApprovalPlan::Allow(_)
        ));

        let card = wait_card(panel.plan(
            "write_file",
            json!({"path": "notes.txt", "content": "done"}),
        ));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review, "Auto review may judge the routine write");
        assert!(card.lasting_scope.is_some(), "the answer may become a rule");

        let card = wait_card(panel.plan("shell", json!({"command": "rm -rf target"})));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert_eq!(
            card.lasting_scope,
            Some(ApprovalScope::Shell {
                prefix: "rm".to_owned()
            })
        );
        // An execution asks even when its pipeline is read-only: the policy
        // says every command, and only the Caution badge is dropped.
        let card = wait_card(panel.plan("shell", json!({"command": "pwd; ls"})));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(
            matches!(
                card.lasting_scope,
                Some(ApprovalScope::Shell { ref prefix }) if prefix.starts_with("pwd")
            ),
            "the answer offers the command's first word"
        );
        assert!(
            crate::bot::approval::cautions_for_call(
                neha_loop::tools::SHELL,
                &json!({"command": "pwd; ls"})
            )
            .is_empty(),
            "a read-only pipeline carries no NotUndoable caution"
        );

        // A stored Allow rule covers the same command on the next try.
        write_rule(&panel, RuleEffect::Allow, "cargo");
        assert!(matches!(
            panel.plan("shell", json!({"command": "cargo test"})),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn ask_every_lets_minimal_prompts_skip_a_routine_mutation() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::AskEvery);
        set_mode(&panel, neha::record::ApprovalMode::NeverAsk);

        assert!(matches!(
            panel.plan(
                "write_file",
                json!({"path": "notes.txt", "content": "done"})
            ),
            ApprovalPlan::Allow(_)
        ));

        // An explicit Ask rule is the User's own boundary and keeps its card.
        write_rule(&panel, RuleEffect::Ask, "rm");
        let card = wait_card(panel.plan("shell", json!({"command": "rm -rf target"})));
        assert_eq!(card.reason, ApprovalReason::Rule);
    }

    #[tokio::test]
    async fn a_disabled_policy_refuses_every_action() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Disabled);

        for (tool, arguments) in [
            ("read_file", json!({"path": "notes.txt"})),
            ("write_file", json!({"path": "notes.txt", "content": "x"})),
            ("shell", json!({"command": "pwd"})),
            ("process_read", json!({"session_id": "bg-1"})),
            ("process_list", json!({})),
        ] {
            match panel.plan(tool, arguments) {
                ApprovalPlan::Refuse(reason) => {
                    assert!(reason.contains("Settings -> Computers"), "{reason}");
                }
                _ => panic!("a Disabled machine refuses {tool}"),
            }
        }
        // Ending a running session is cleanup, not new execution.
        assert!(matches!(
            panel.plan("process_stop", json!({"session_id": "bg-1"})),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn a_solo_group_carries_the_same_trust_as_a_chat() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.move_to_group(panel.bot.owner, None, false);

        assert!(matches!(
            panel.plan(
                "write_file",
                json!({"path": "notes.txt", "content": "done"})
            ),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan("shell", json!({"command": "cargo test"})),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn a_second_human_or_a_public_role_tightens_the_solo_group_at_once() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        // The machine was already allowed before the container grew a second
        // human, so the next mutation cannot fall back to the first-use card.
        panel.allow_first_use();
        let group = panel.move_to_group(panel.bot.owner, None, false);
        let second = Id::new();

        // The second human arrives while the machine is still Allow: the very
        // next mutation is a boundary card with no lasting answer.
        panel.add_group_member(group, panel.bot.owner, second);
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);

        // A public role alone tightens the next solo Group the same way.
        let public = panel_with("local", false, None).await;
        public.set_policy(LocalExecutionPolicy::Allow);
        public.allow_first_use();
        public.move_to_group(public.bot.owner, None, true);
        let card = wait_card(public.plan(
            "write_file",
            json!({"path": "notes.txt", "content": "done"}),
        ));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert_eq!(card.lasting_scope, None);
    }

    #[tokio::test]
    async fn a_non_owner_in_a_shared_group_never_uses_allow_or_lasts() {
        let mut panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        let second = Id::new();
        panel.move_to_group(panel.bot.owner, Some(second), false);
        panel.set_acting(second);

        // The first use of the owner's machine asks, and a non-owner's answer
        // cannot become a lasting rule.
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert_eq!(card.lasting_scope, None);
        assert!(!card.auto_review);
        for (tool, arguments) in [
            (
                neha_loop::tools::PROCESS_READ,
                json!({"session_id": "bg-1"}),
            ),
            (neha_loop::tools::PROCESS_LIST, json!({})),
        ] {
            let card = wait_card(panel.plan(tool, arguments));
            assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
            assert!(!card.auto_review);
            assert_eq!(card.lasting_scope, None);
        }

        // A legacy consent set never turns the non-owner's action into an
        // auto-reviewed card, and even a read asks the machine owner.
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .insert_first_use_allowed((panel.bot.id, second, panel.computer));
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(!card.auto_review);
        assert_eq!(card.lasting_scope, None);
        let card = wait_card(panel.plan("read_file", json!({"path": "notes.txt"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(!card.auto_review);
        for (tool, arguments) in [
            (
                neha_loop::tools::PROCESS_READ,
                json!({"session_id": "bg-1"}),
            ),
            (neha_loop::tools::PROCESS_LIST, json!({})),
        ] {
            let card = wait_card(panel.plan(tool, arguments));
            assert_eq!(card.reason, ApprovalReason::Review);
            assert!(!card.auto_review);
            assert_eq!(card.lasting_scope, None);
        }

        // After the owner's one-time answer for this Run, every later action
        // still waits for the owner: the consent sets belong to the owner's
        // own conversations.
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .insert_local_run(panel.run.id);
        let card = wait_card(panel.plan("list_files", json!({"path": "."})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(!card.auto_review);
        assert_eq!(card.lasting_scope, None);
        for (tool, arguments) in [
            (
                neha_loop::tools::PROCESS_READ,
                json!({"session_id": "bg-1"}),
            ),
            (neha_loop::tools::PROCESS_LIST, json!({})),
        ] {
            let card = wait_card(panel.plan(tool, arguments));
            assert_eq!(card.reason, ApprovalReason::Review);
            assert!(!card.auto_review);
            assert_eq!(card.lasting_scope, None);
        }

        // Minimal prompts is no shortcut for another User's Local action.
        set_mode(&panel, neha::record::ApprovalMode::NeverAsk);
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(!card.auto_review);
    }

    #[tokio::test]
    async fn a_non_owners_local_action_refuses_an_unanswerable_container() {
        use neha::record::ApprovalMode;

        // The shared Bot runs in another User's private Chat, which the
        // machine's owner cannot read or answer.
        let mut panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.set_acting(Id::new());
        for (tool, arguments) in [
            ("read_file", json!({"path": "notes.txt"})),
            ("shell", json!({"command": "cargo test"})),
        ] {
            match panel.plan(tool, arguments) {
                ApprovalPlan::Refuse(reason) => {
                    assert_eq!(reason, super::LOCAL_OWNER_ONLY_REFUSAL);
                }
                _ => panic!("a non-owner private Chat must refuse {tool}"),
            }
        }
        // Stopping a session is cleanup the daemon owner-key check alone
        // governs, so it reaches the Computer even in an unanswerable Chat and
        // on a paused machine.
        panel.set_policy(LocalExecutionPolicy::Disabled);
        assert!(matches!(
            panel.plan("process_stop", json!({"session_id": "bg-1"})),
            ApprovalPlan::Allow(_)
        ));

        // A shared Group owned by someone else keeps the machine's owner out,
        // so its card could never be answered either.
        let mut panel = panel_with("local", false, None).await;
        let second = Id::new();
        panel.move_to_group(second, None, false);
        panel.set_acting(second);
        match panel.plan("shell", json!({"command": "cargo test"})) {
            ApprovalPlan::Refuse(reason) => {
                assert_eq!(reason, super::LOCAL_OWNER_ONLY_REFUSAL);
            }
            _ => panic!("a Group the owner cannot write in must refuse the action"),
        }

        // The same refusal holds in every approval mode.
        set_mode(&panel, ApprovalMode::Auto);
        match panel.plan("read_file", json!({"path": "notes.txt"})) {
            ApprovalPlan::Refuse(reason) => {
                assert_eq!(reason, super::LOCAL_OWNER_ONLY_REFUSAL);
            }
            _ => panic!("Auto review never makes an unanswerable card runnable"),
        }
    }

    #[tokio::test]
    async fn external_taint_never_downgrades_an_ask_first_first_use() {
        use neha::record::ApprovalMode;

        let panel = panel_with("local", false, None).await;
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));

        for mode in [ApprovalMode::Auto, ApprovalMode::NeverAsk] {
            set_mode(&panel, mode);
            for (tool, arguments) in [
                ("shell", json!({"command": "cargo test"})),
                (
                    "write_file",
                    json!({"path": "notes.txt", "content": "from outside"}),
                ),
            ] {
                let card = wait_card(panel.plan(tool, arguments));
                assert_eq!(
                    card.reason,
                    ApprovalReason::FirstUseLocal,
                    "{mode:?} must keep the first-use card for a tainted {tool}"
                );
                assert!(
                    !card.auto_review,
                    "a reviewer Model never waives the machine's first use"
                );
            }
        }
    }

    #[tokio::test]
    async fn an_unattended_handoff_with_ask_first_still_asks() {
        let panel = panel_with("local", false, None).await;
        // The machine's AskFirst policy is in effect and the Bot's first use
        // was already answered. A handoff Run has no User Message.
        panel.allow_first_use();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
        }

        let card = wait_card(panel.plan(
            "write_file",
            json!({"path": "notes.txt", "content": "done"}),
        ));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);
    }

    #[tokio::test]
    async fn a_paused_local_source_refuses_a_transfer_before_its_card() {
        let panel = panel_with("local", false, None).await;
        let destination = panel.grant_ssh("Build Box", "/srv");
        panel.set_policy(LocalExecutionPolicy::Disabled);

        match panel.plan(
            neha_loop::tools::TRANSFER_FILE,
            json!({
                "computer": destination.to_string(),
                "from_path": "/home/ada/source.txt",
                "to_path": "/srv/source.txt",
            }),
        ) {
            ApprovalPlan::Refuse(reason) => {
                assert!(reason.contains("paused"), "{reason}");
            }
            _ => panic!("a paused Local source must refuse the transfer"),
        }
    }

    #[tokio::test]
    async fn an_explicit_ask_rule_matches_only_the_call_it_covers() {
        let panel = panel_with("local", false, None).await;
        write_shell_rule_for(&panel, panel.computer, RuleEffect::Ask, "rm");
        let state = panel.space.state.read().expect("the Space state");
        let run = state.runs.get(&panel.run.id).expect("the Run");
        let bot = state.bots.get(&panel.bot.id).expect("the Bot");
        let log = panel.log();

        assert!(super::explicit_ask_rule_matches(
            &state,
            &log,
            run,
            bot,
            &call("shell", json!({"command": "rm -rf target"})),
        ));
        assert!(
            !super::explicit_ask_rule_matches(
                &state,
                &log,
                run,
                bot,
                &call("shell", json!({"command": "cargo test"})),
            ),
            "a narrow Ask rule does not block every Auto review shell call"
        );
        assert!(
            super::explicit_ask_rule_matches(
                &state,
                &log,
                run,
                bot,
                &call("shell", json!({"command": "echo ok && rm -rf /"})),
            ),
            "a compound command an Ask prefix cannot judge must not be auto-allowed"
        );
    }

    #[tokio::test]
    async fn a_process_write_keeps_the_local_gates_of_process_start() {
        use neha::record::ApprovalMode;

        let write = || {
            (
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "input": "make install\n"}),
            )
        };

        // AskEvery asks for a background write too, and Minimal prompts skips
        // only the routine card of the owner's watched solo conversation.
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::AskEvery);
        panel.allow_first_use();
        let (tool, arguments) = write();
        let card = wait_card(panel.plan(tool, arguments.clone()));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);
        set_mode(&panel, ApprovalMode::NeverAsk);
        assert!(matches!(
            panel.plan(tool, arguments),
            ApprovalPlan::Allow(_)
        ));

        // A shared Group asks the owner.
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        let second = Id::new();
        panel.move_to_group(panel.bot.owner, Some(second), false);
        let (tool, arguments) = write();
        let card = wait_card(panel.plan(tool, arguments));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);

        // Another User's background write waits for the machine's owner every
        // time and never becomes reviewable.
        let mut panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        let second = Id::new();
        panel.move_to_group(panel.bot.owner, Some(second), false);
        panel.set_acting(second);
        let (tool, arguments) = write();
        let card = wait_card(panel.plan(tool, arguments.clone()));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert!(!card.auto_review);
        assert_eq!(card.lasting_scope, None);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .insert_local_run(panel.run.id);
        let card = wait_card(panel.plan(tool, arguments));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(!card.auto_review);
        assert_eq!(card.lasting_scope, None);

        // An unattended handoff asks a card instead of writing silently.
        let panel = panel_with("local", false, None).await;
        panel.allow_first_use();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
        }
        let (tool, arguments) = write();
        let card = wait_card(panel.plan(tool, arguments));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);

        // An unattended first use offers no lasting machine consent.
        let panel = panel_with("local", false, None).await;
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
        }
        let (tool, arguments) = write();
        let card = wait_card(panel.plan(tool, arguments));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert!(!card.auto_review);
        assert_eq!(
            card.lasting_scope, None,
            "an unattended first use must not offer lasting machine consent"
        );
    }

    #[tokio::test]
    async fn minimal_prompts_never_skip_another_users_local_action() {
        let panel = panel_with("local", false, None).await;
        let second = Id::new();
        let owner_run = {
            let state = panel.space.state.read().expect("the Space state");
            state.runs.get(&panel.run.id).expect("the Run").clone()
        };
        assert!(super::minimal_prompts_may_skip(
            &panel.space.state.read().expect("the Space state"),
            &owner_run
        ));

        let second_run = {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .chats
                .get_mut(&panel.bot.chat)
                .expect("the Chat")
                .owner = second;
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.acting = second;
            run.clone()
        };
        assert!(
            !super::minimal_prompts_may_skip(
                &panel.space.state.read().expect("the Space state"),
                &second_run
            ),
            "another User's Run on the owner's Local Computer keeps its card"
        );
    }

    #[tokio::test]
    async fn an_unattended_run_never_takes_the_allow_shortcut() {
        use neha::record::RunOrigin;

        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .runs
                .get_mut(&panel.run.id)
                .expect("the run is projected")
                .origin = RunOrigin::StandingWork;
        }

        let card = wait_card(panel.plan(
            "write_file",
            json!({"path": "notes.txt", "content": "done"}),
        ));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);
        // A read is still ordinary work, and a read-only pipeline is not a
        // mutation-class action: a Watcher's fixed `cat` check keeps running.
        assert!(matches!(
            panel.plan("read_file", json!({"path": "notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan("shell", json!({"command": "cat notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn a_handoff_run_keeps_its_first_use_and_rules_not_the_allow_shortcut() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        {
            // A Bot handoff starts a user-origin Run with no User Message:
            // unattended, but not externally triggered.
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
        }

        // The Allow policy is no shortcut for an unattended Run: its first
        // use still asks.
        let card = wait_card(panel.plan(
            "write_file",
            json!({"path": "notes.txt", "content": "done"}),
        ));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert_eq!(
            card.lasting_scope, None,
            "an unattended first use offers no lasting whole-machine scope"
        );

        // After the machine is allowed for this Bot, an unattended handoff Run
        // still asks: the Allow policy is the owner's watched-conversation
        // shortcut, and only a stored rule decides a Run nobody watches.
        panel.allow_first_use();
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert_eq!(card.lasting_scope, None);
        assert!(card.auto_review);

        // A stored Allow rule is the one answer that covers it.
        write_shell_rule_for(&panel, panel.computer, RuleEffect::Allow, "cargo test");
        assert!(matches!(
            panel.plan("shell", json!({"command": "cargo test"})),
            ApprovalPlan::Allow(_)
        ));

        // An externally triggered Run (Automation, Watcher, process wake)
        // still asks for a mutation-class action.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.runs.get_mut(&panel.run.id).expect("the Run").origin =
                neha::record::RunOrigin::StandingWork;
        }
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert_eq!(card.lasting_scope, None);
    }

    #[tokio::test]
    async fn external_taint_reviews_mutations_but_not_reads() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));

        for (tool, arguments) in [
            (
                "write_file",
                json!({"path": "notes.txt", "content": "from outside"}),
            ),
            ("shell", json!({"command": "rm -rf target"})),
            (
                "process_start",
                json!({"command": "cargo build", "wait_ms": 0}),
            ),
        ] {
            let card = wait_card(panel.plan(tool, arguments));
            assert_eq!(
                card.reason,
                ApprovalReason::Review,
                "a tainted {tool} is reviewed"
            );
            assert!(card.auto_review, "Auto review may judge a tainted {tool}");
            assert_eq!(card.lasting_scope, None);
        }

        // A read and a read-only pipeline change nothing and still run.
        assert!(matches!(
            panel.plan("read_file", json!({"path": "notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
        for command in ["pwd", "ls -la", "git status"] {
            assert!(
                matches!(
                    panel.plan("shell", json!({"command": command})),
                    ApprovalPlan::Allow(_)
                ),
                "tainted {command} is read-only and runs"
            );
        }
    }

    #[tokio::test]
    async fn a_windows_quoted_shell_remains_a_tainted_mutation() {
        let panel = panel_with("local", false, None).await;
        {
            let (frames, _incoming) = tokio::sync::mpsc::channel(1);
            panel.space.plane.links.connect(
                panel.computer,
                frames,
                crate::computer_link::AccessCapabilities {
                    path_style: neha::folder::PathStyle::Windows,
                    ..crate::computer_link::AccessCapabilities::SUPPORTED
                },
            );
        }
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));

        // A plain quoted-free command stays a read-only pipeline on Windows.
        assert!(matches!(
            panel.plan("shell", json!({"command": "grep todo src"})),
            ApprovalPlan::Allow(_)
        ));
        // `cmd.exe` does not treat `'` as quoting, so the classifier refuses
        // the bound command and the tainted call keeps its Review card.
        let card = wait_card(panel.plan("shell", json!({"command": "grep 'todo' src"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
    }

    #[tokio::test]
    async fn minimal_prompts_never_skips_a_tainted_local_mutation() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        set_mode(&panel, neha::record::ApprovalMode::NeverAsk);
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));

        let card =
            wait_card(panel.plan("write_file", json!({"path": "notes.txt", "content": "x"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
    }
}
