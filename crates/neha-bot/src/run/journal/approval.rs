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

use crate::approval::{
    ReadDecision, ReadTarget, ScriptCall, ambiguous_rule_at, ambiguous_ssh_shell, decisive_rule,
    display_scope, grant_folder_for, lasting_scope_at, persistable_grant_for, read_grant_for,
    rule_matches_at_for_target, rule_specificity, script_call,
};
use neha_record::state::{RuleView, State};

use super::RunLog;
use neha_loop::LoopError;

/// The card data an ordinary approval decision needs.
pub struct ApprovalCard {
    pub bot: Id,
    pub computer: Id,
    pub path_style: PathStyle,
    pub chat: Id,
    pub reason: ApprovalReason,
    pub ambiguous: bool,
    pub rule: Option<Id>,
    pub lasting_scope: Option<ApprovalScope>,
    pub lasting_scope_display: Option<ApprovalScope>,
    pub grant_folder: Option<String>,
    pub read_grant_folder: Option<String>,
    /// The source Computer a `transfer_file` card records, resolved by the
    /// precheck that ran when the card was planned. Dispatch copies from this
    /// identifier, so a rename while the card waits cannot move the bytes.
    pub transfer_from: Option<Id>,
    /// The directory the action itself lands in: the Run's on its Home
    /// Computer, and the target Computer's own base directory on an SSH one.
    pub cwd: Option<String>,
    /// The digest of the target SSH Computer's settings when the card was
    /// planned. Dispatch compares it with the target as it is then, so the
    /// answer cannot run on a machine the User did not see.
    pub ssh_settings: Option<String>,
    /// The digest of the source SSH Computer's settings when a `transfer_file`
    /// card was planned. Dispatch compares it with the source runtime that
    /// will read the bytes, so a copy cannot leave a machine the User did not
    /// see.
    pub transfer_from_settings: Option<String>,
    /// Whether Auto review may judge this card before the User sees it.
    ///
    /// Set for a card Standard would ask about and Auto review may judge: the
    /// review Model may allow the action under Auto, and a refusal or failure
    /// still leaves the User the card. A hard line (an explicit Ask rule, a
    /// blind secret fill, a first use, or a boundary without a reviewer) never
    /// sets it.
    pub auto_review: bool,
    /// Whether Standard would allow this action and external taint alone
    /// raised the card for Auto review.
    ///
    /// Process-local only and never written to the wire or the record. Under
    /// Auto a reviewer Allow or Error falls back to Standard and lets the
    /// action run; only an explicit reviewer Ask keeps a card.
    pub review_only: bool,
    /// The editable outgoing draft this card asks to send, when it sends one.
    pub outgoing_draft: Option<neha::record::OutgoingDraft>,
    pub dispatched: Dispatched,
}

/// Returns the script metadata for a resolved script call, when it is loaded.
fn script_metadata<'a>(
    state: &'a State,
    script: &ScriptCall,
) -> Option<&'a neha::record::SkillScript> {
    state
        .skills
        .iter()
        .find(|skill| skill.id == script.skill)?
        .scripts
        .iter()
        .find(|candidate| candidate.name == script.name)
}

/// Returns whether Minimal prompts may skip a routine card for this Run.
///
/// The low-friction answer belongs only to the owner's watched solo work
/// ([`neha_record::state::LocalTrustTier::OwnerWatched`]): a shared container,
/// another User's Run, a Watcher, and an unattended Schedule keep their cards.
/// A clean owner Schedule skips only its Local machine actions, in the local
/// planner and only under the machine's `Allow` policy; it never takes the
/// generic Minimal skip for Space MCP, management, or Automation writes.
pub fn minimal_prompts_may_skip(state: &State, run: &neha_record::state::RunView) -> bool {
    minimal_prompts_may_skip_with_taint(state, run, run.external_taint == Some(true))
}

/// Returns whether Minimal prompts may skip a routine card when the caller
/// knows the Run's live external taint.
///
/// External taint is still accepted by callers for future tightening; today
/// only `OwnerWatched` qualifies and it never skips a tainted Automation
/// create or update (that hard rule lives with the caller).
pub fn minimal_prompts_may_skip_with_taint(
    state: &State,
    run: &neha_record::state::RunView,
    _external: bool,
) -> bool {
    matches!(
        state.local_trust_tier(run),
        neha_record::state::LocalTrustTier::OwnerWatched
    )
}

/// Why a Local action another User cannot have answered is refused outright.
pub const LOCAL_OWNER_ONLY_REFUSAL: &str = "This Bot runs on its owner's Local Computer; only the \
     machine's owner can approve Local actions here. Move the Bot to a Hosted Computer to share it.";

/// What one ordinary Computer action's approval check decided.
pub enum ApprovalPlan {
    /// The action may start with the identities the decision resolved.
    Allow(Dispatched),
    /// The action cannot run, and its failed result says why.
    Refuse(String),
    /// The action waits for the User; the recorder writes the card. Boxed so
    /// the plan does not carry the card's fields through every action.
    Wait(Box<ApprovalCard>),
}

/// Reads any cold external-taint evidence (Subagent history or evicted consumed
/// deliveries) for `log.run` outside the State lock.
///
/// The approval boundary reads the external level: a parent, earlier turn, or
/// consumed child delivery that only read its own Computer leaves no external
/// content.
async fn resolve_run_outside_taint(
    log: &RunLog<'_>,
) -> Result<Option<crate::computer_access::ResolvedOutsideTaint>, LoopError> {
    let evidence = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let run = state
            .runs
            .get(&log.run)
            .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?
            .clone();
        crate::computer_access::cold_outside_taint(&state, &run)
    };
    match evidence {
        Some(evidence) => Ok(Some(
            crate::computer_access::resolve_outside_taint(&log.store().reader(), &evidence).await,
        )),
        None => Ok(None),
    }
}

/// Decides one action with the outside-taint evidence read from the record.
///
/// A Subagent continuation replays earlier turns that may have left Hot, and a
/// Run's consumed deliveries may have been evicted from Hot, so the synchronous
/// projection alone cannot resolve cold taint evidence.
pub async fn plan_approval_async(
    log: &RunLog<'_>,
    call: &LoopCall,
) -> Result<ApprovalPlan, LoopError> {
    // Read only the cold evidence keys under the State lock, then release it
    // for the record query. The plan itself is built from a fresh State below
    // so a drain or rule written during the query is not lost.
    let outside = resolve_run_outside_taint(log).await?;
    // A `process_write` into a background session another Run started is a
    // cross-Run reach: the row's anchor names the Run that started it, while a
    // wake Run's own anchor is the same Message. Read that evidence outside
    // the state lock; the planner below turns it into a first-use card when the
    // Group's answer covered only the starting Run.
    let cross_run_background = writes_another_runs_background_process(log, call).await;
    let run_vault_requests = if screen_secret_fills(call).is_empty() {
        Vec::new()
    } else {
        log.store()
            .reader()
            .vault_requests_for_run(log.run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
    };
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
            outside.as_ref(),
            cross_run_background,
            Some(&run_vault_requests),
        )?
    };
    // Verify every Vault secret referenced by a blind-typing action opens and
    // fits within the typing limit before writing an Approval Card: the User
    // should never approve a call destined to fail on an unreadable or empty
    // entry. The unsealed value is dropped immediately and never retained here.
    if matches!(&plan, ApprovalPlan::Wait(_)) {
        for (entry_name, field) in screen_secret_fills(call) {
            if let Err(reason) = neha_vault::resolve_secret_field(
                &log.store().record(),
                log.state(),
                log.plane.secrets.as_ref(),
                neha_vault::SecretFieldTarget {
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
pub fn plan_approval_bound(
    state: &State,
    log: &RunLog<'_>,
    call: &LoopCall,
    bound: Option<(&SshComputerConfig, &str)>,
) -> Result<ApprovalPlan, LoopError> {
    plan_approval_bound_with_taint(state, log, call, bound, None, false, None)
}

/// Asynchronous counterpart to [`plan_approval_bound`] that resolves cold
/// Subagent history and evicted consumed deliveries from the projection before
/// evaluating the approval policy against a fresh State snapshot.
pub async fn plan_approval_bound_async(
    log: &RunLog<'_>,
    call: &LoopCall,
    bound: Option<(&SshComputerConfig, &str)>,
) -> Result<ApprovalPlan, LoopError> {
    let outside = resolve_run_outside_taint(log).await?;
    let run_vault_requests = if screen_secret_fills(call).is_empty() {
        Vec::new()
    } else {
        log.store()
            .reader()
            .vault_requests_for_run(log.run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
    };
    let state = log
        .state()
        .read()
        .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
    plan_approval_bound_with_taint(
        &state,
        log,
        call,
        bound,
        outside.as_ref(),
        false,
        Some(&run_vault_requests),
    )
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
        crate::computer_access::resolve_tool_target(&state, run, bot, &call.arguments)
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
        neha_loop::tools::SCREEN_ACT | neha_loop::tools::BROWSER_ACT => {
            let secret_kind = if call.tool == neha_loop::tools::BROWSER_ACT {
                "fill_secret"
            } else {
                "type_secret"
            };
            call.arguments
                .get("actions")
                .and_then(Value::as_array)
                .map(|actions| {
                    actions
                        .iter()
                        .filter(|action| {
                            action.get("kind").and_then(Value::as_str) == Some(secret_kind)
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
                .unwrap_or_default()
        }
        neha_loop::tools::APP_ACT => call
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
    outside_external: Option<&crate::computer_access::ResolvedOutsideTaint>,
    cross_run_background: bool,
    run_vault_requests: Option<&[neha_record::state::VaultRequestView]>,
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
    let home = crate::computer_access::home_computer(&run, &bot);
    let computer =
        match crate::computer_access::resolve_tool_target(state, &run, &bot, &call.arguments) {
            Ok(computer) => computer,
            Err(reason) => return Ok(ApprovalPlan::Refuse(reason)),
        };
    if let Err(error) =
        crate::computer_access::resolve_run_computer_use(state, &run, &bot, computer)
    {
        return Ok(ApprovalPlan::Refuse(error.message().to_owned()));
    }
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
        if let Some(reason) = neha::computer::process_version_refusal(version) {
            return Ok(ApprovalPlan::Refuse(reason));
        }
        if call.tool == neha_loop::tools::PROCESS_START
            && call.arguments.get("cwd").is_some_and(|cwd| !cwd.is_null())
            && let Some(reason) = neha::computer::process_cwd_version_refusal(version)
        {
            return Ok(ApprovalPlan::Refuse(reason));
        }
        if call.tool == neha_loop::tools::PROCESS_READ
            && call
                .arguments
                .get("wait_for_exit")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            && let Some(reason) = neha::computer::process_wait_for_exit_version_refusal(version)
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
            && let Some(reason) = neha::computer::process_background_version_refusal(version)
        {
            return Ok(ApprovalPlan::Refuse(reason));
        }
    }
    // A Worker older than the Hosted browser tools would close its channel on
    // the command or ignore the scroll axis. Refusing here keeps a first-use
    // card (and the Vault audit behind a `fill_secret`) from asking for work
    // the machine will never accept; the dispatch gate stays as the last word.
    if neha_loop::tools::is_browser(&call.tool)
        && let Some(version) = log.links().channel_version(computer)
        && let Some(reason) = neha::computer::browser_cdp_version_refusal(version)
    {
        return Ok(ApprovalPlan::Refuse(reason));
    }
    let style = log.links().path_style(computer);
    // First-use answers belong to a Local Computer's file fence. An SSH host
    // has no fence to consent to, so its own guard below decides every action.
    let local = computer_view.kind == "local";
    let ssh = computer_view.kind == "ssh";
    // Whether this Run read content from outside the Space's own machines:
    // Space MCP, open web, Library Pages, externalRead scripts, SSH hosts,
    // Watcher/ProcessEvent input, or a Subagent carrying external taint.
    // Reading a Hosted or Local Computer never sets it.
    let external = run.external_taint == Some(true)
        || crate::computer_access::tainted_outside_computer_with_cold(
            state,
            &run,
            outside_external,
        );
    // One tier decides every Local shortcut and the SSH runtime Allow: the
    // owner's own watched or scheduled work on their own solo machine. A
    // schedule that read outside the Space's own machines loses its tier.
    let tier = if run.acting != computer_view.owner {
        neha_record::state::LocalTrustTier::Shared
    } else {
        match state.local_trust_tier(&run) {
            neha_record::state::LocalTrustTier::OwnerSchedule if external => {
                neha_record::state::LocalTrustTier::UnattendedExternal
            }
            other => other,
        }
    };
    let watched = tier == neha_record::state::LocalTrustTier::OwnerWatched;
    let scheduled = tier == neha_record::state::LocalTrustTier::OwnerSchedule;
    let owner_trusted = watched || scheduled;
    // A Group's FirstUseLocal answer covers its own Run only, so it counts
    // beside the lasting first-use allowance and never writes one. The
    // process-write gate below uses it too: a background process outlives the
    // Run that started it, so a later Run on the same machine may not inherit
    // an answer that other Run received.
    let first_use = local
        && !state.first_use_allowed(bot.id, log.acting, computer)
        && !state.local_run_allowed(log.run);
    let approval_mode = state.approval_mode(log.acting);
    let never_ask = approval_mode == neha::record::ApprovalMode::NeverAsk
        && match tier {
            neha_record::state::LocalTrustTier::OwnerWatched => true,
            neha_record::state::LocalTrustTier::OwnerSchedule => !external,
            neha_record::state::LocalTrustTier::UnattendedExternal
            | neha_record::state::LocalTrustTier::Shared => false,
        };
    // A transfer that reads from an un-first-used AskFirst Local source asks
    // that source's owner once, unless Minimal prompts already skips routine
    // first-use cards in the owner's watched solo conversation. A target on
    // an SSH host keeps its own SSH guard instead.
    let transfer_source_first_use =
        if call.tool == neha_loop::tools::TRANSFER_FILE && !ssh && !never_ask {
            transfer_from.filter(|&source| {
                state.computers.get(&source).is_some_and(|view| {
                    view.kind == "local"
                        && state.effective_local_execution_policy(view)
                            == LocalExecutionPolicy::AskFirst
                        && !state.first_use_allowed(bot.id, log.acting, source)
                        && !state.local_run_allowed(log.run)
                })
            })
        } else {
            None
        };
    // Stopping a session is cleanup, not new execution. A shared non-owner Bot
    // still needs to end background work the machine already started; the
    // daemon only stops a session whose Space-derived owner key matches the
    // Run's, so no approval is needed.
    if local && call.tool == neha_loop::tools::PROCESS_STOP {
        return Ok(ApprovalPlan::Allow(Dispatched {
            script: None,
            mcp: None,
            computer: (computer != home).then_some(computer),
            effective_arguments: None,
        }));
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
        ssh.then(|| crate::approval::ssh_resolved_call(call, base_cwd.as_deref(), style));
    let (judged, ssh_path_unnamed) = match judged_ssh.as_ref() {
        Some(judged) => (&judged.call, judged.path_unnamed),
        None => (call, false),
    };
    let judged_cwd = if ssh { None } else { base_cwd.as_deref() };
    // Whether this call runs or writes on an SSH Computer. Its host has no
    // fence, so every such action asks by default; a read-only host refuses it
    // outright. `read_only_refusal` is the one authority on which tools those
    // are, and the runtime repeats its refusal at dispatch. A transfer to an
    // SSH destination also keeps the SSH guard.
    let ssh_guard = ssh
        && (log
            .plane
            .computer
            .ssh_read_only_refusal(&call.tool)
            .is_some()
            || call.tool == neha_loop::tools::TRANSFER_FILE);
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
    // write confirmation a shell write has; its command was approved when the
    // session started, so no command rule applies again.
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
        let process_card = |reason: ApprovalReason,
                            lasting: Option<ApprovalScope>,
                            auto_review: bool,
                            review_only: bool| {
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
                review_only,
                dispatched: Dispatched {
                    script: None,
                    mcp: None,
                    computer: (computer != home).then_some(computer),
                    effective_arguments: None,
                },
                outgoing_draft: None,
            }))
        };
        // Another User's Local action waits for the machine's owner every
        // time: the consent sets belong to the owner's own conversations, and
        // no lifecycle call except the cleanup stop above is an exception.
        if local && run.acting != computer_view.owner {
            return Ok(if first_use {
                process_card(ApprovalReason::FirstUseLocal, None, false, false)
            } else {
                process_card(ApprovalReason::Review, None, false, false)
            });
        }
        // A write into a background process another Run started reaches the
        // same Local Computer without any first use of this Run's own. A
        // Group's first-use answer is deliberately Run-scoped, so the later
        // Run asks the human once before words from an untrusted terminal are
        // typed into the machine. The human's own decision outranks the
        // reviewer model's. When the owner already configured `Allow` on this
        // machine in their solo container, a `ProcessEvent` wake is past
        // first-use and falls through to the human `Review` gate below.
        let solo_allow_process_wake = local
            && tier != neha_record::state::LocalTrustTier::Shared
            && run.origin == neha::record::RunOrigin::ProcessEvent
            && state.effective_local_execution_policy(&computer_view)
                == LocalExecutionPolicy::Allow;
        if writes
            && cross_run_background
            && first_use
            && !never_ask
            && !scheduled
            && !solo_allow_process_wake
        {
            return Ok(process_card(
                ApprovalReason::FirstUseLocal,
                None,
                false,
                false,
            ));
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
            return Ok(process_card(ApprovalReason::Review, None, false, false));
        }
        // A background write on a Local Computer keeps every gate its process
        // start had: another User's one-time confirmation, the owner's
        // per-machine policy, a shared container, and an unattended Run.
        if local && writes {
            let policy = state.effective_local_execution_policy(&computer_view);
            let solo = tier != neha_record::state::LocalTrustTier::Shared;
            // The owner's own Schedule has its own three-mode rule below; the
            // owner's watched solo work keeps the attended policy shortcut.
            if scheduled {
                if cross_run_background && first_use && !never_ask {
                    return Ok(process_card(
                        ApprovalReason::Rule,
                        lasting_scope_at(judged, judged_cwd, style),
                        false,
                        false,
                    ));
                }
                if never_ask && policy == LocalExecutionPolicy::Allow {
                    return Ok(ApprovalPlan::Allow(Dispatched {
                        script: None,
                        mcp: None,
                        computer: (computer != home).then_some(computer),
                        effective_arguments: None,
                    }));
                }
                if approval_mode != neha::record::ApprovalMode::Auto && {
                    let process_tool = neha_loop::tools::approval_tool(&call.tool);
                    let process_rules: Vec<RuleView> = state
                        .rules_of(bot.id)
                        .into_iter()
                        .filter(|rule| rule.user == log.acting && rule.tool == process_tool)
                        .filter(|rule| match rule.computer.or(rule.app_computer) {
                            Some(covered) => covered == computer,
                            None => computer == home,
                        })
                        .filter(|rule| {
                            rule_matches_at_for_target(rule, judged, judged_cwd, None, style, false)
                        })
                        .cloned()
                        .collect();
                    decisive_rule(&process_rules) == Some(Decision::Allow)
                } {
                    return Ok(ApprovalPlan::Allow(Dispatched {
                        script: None,
                        mcp: None,
                        computer: (computer != home).then_some(computer),
                        effective_arguments: None,
                    }));
                }
                return Ok(process_card(
                    ApprovalReason::Rule,
                    lasting_scope_at(judged, judged_cwd, style),
                    approval_mode == neha::record::ApprovalMode::Auto,
                    false,
                ));
            }
            let attended = watched || state.attended_for_management(&run);
            if first_use
                && (!solo || !attended || policy == LocalExecutionPolicy::AskFirst)
                && !never_ask
            {
                return Ok(process_card(
                    ApprovalReason::FirstUseLocal,
                    attended.then_some(ApprovalScope::LocalComputer { computer }),
                    false,
                    false,
                ));
            }
            if !solo {
                return Ok(process_card(ApprovalReason::Review, None, true, false));
            }
            if !attended {
                return Ok(if run.origin != neha::record::RunOrigin::User {
                    process_card(ApprovalReason::Review, None, true, false)
                } else {
                    process_card(ApprovalReason::Rule, None, true, false)
                });
            }
            if matches!(
                policy,
                LocalExecutionPolicy::Allow | LocalExecutionPolicy::AskFirst
            ) {
                if approval_mode == neha::record::ApprovalMode::Auto && external {
                    return Ok(process_card(ApprovalReason::Review, None, true, true));
                }
                return Ok(ApprovalPlan::Allow(Dispatched {
                    script: None,
                    mcp: None,
                    computer: (computer != home).then_some(computer),
                    effective_arguments: None,
                }));
            }
            if never_ask {
                return Ok(ApprovalPlan::Allow(Dispatched {
                    script: None,
                    mcp: None,
                    computer: (computer != home).then_some(computer),
                    effective_arguments: None,
                }));
            }
            return Ok(process_card(ApprovalReason::Rule, None, true, false));
        }
        return Ok(ApprovalPlan::Allow(Dispatched {
            script: None,
            mcp: None,
            computer: (computer != home).then_some(computer),
            effective_arguments: None,
        }));
    }
    // A Local skill's script asks before its first run for the acting User. A
    // call that names no script the Bot has cannot run at all: it fails here,
    // before a card could consume a Computer's first use or a script's.
    let script = match script_call(state, bot.id, call) {
        Ok(script) => script,
        Err(reason) => return Ok(ApprovalPlan::Refuse(reason)),
    };
    // A script declared `alwaysAsk` or carrying an outgoing draft always asks
    // its acting User, before any Hosted, Local policy, rule, prompt-mode, or
    // Auto-review shortcut can allow it. It never offers a lasting scope.
    if let Some(resolved) = &script
        && let Some(metadata) = script_metadata(state, resolved)
        && (metadata.always_ask || metadata.outgoing_draft.is_some())
    {
        let outgoing_draft = metadata
            .outgoing_draft
            .as_ref()
            .and_then(|spec| spec.draft_from_arguments(&call.arguments));
        let ssh_settings = if ssh {
            computer_view.ssh.as_ref().map(|config| {
                log.plane
                    .computer
                    .ssh_settings_digest(config, &computer_view.workspace)
            })
        } else {
            None
        };
        return Ok(ApprovalPlan::Wait(Box::new(ApprovalCard {
            bot: bot.id,
            computer,
            path_style: style,
            chat: run.chat,
            reason: ApprovalReason::Rule,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            grant_folder: None,
            read_grant_folder: None,
            transfer_from,
            cwd: approval_card_cwd(call, base_cwd.as_deref(), style),
            ssh_settings,
            transfer_from_settings: transfer_from_settings.clone(),
            auto_review: false,
            review_only: false,
            outgoing_draft,
            dispatched: Dispatched {
                script: Some(resolved.identity()),
                mcp: None,
                computer: (computer != home).then_some(computer),
                effective_arguments: None,
            },
        })));
    }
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
    let app_tool = neha::tool::is_app_tool(&call.tool);
    if app_tool && !log.links().offers_apps(&computer_view, log.acting) {
        return Ok(ApprovalPlan::Refuse(
            "Local app control requires the Computer owner and a ready driver".into(),
        ));
    }
    // The application observation and action surface arrived in channel
    // version 22. A daemon older than that would reject the new frame or
    // ignore a query, so refuse before approval and again after binding.
    if app_tool
        && (matches!(
            call.tool.as_str(),
            neha_loop::tools::APP_OBSERVE | neha_loop::tools::APP_ACT
        ) || (call.tool == neha_loop::tools::APP_WINDOWS
            && call
                .arguments
                .get("query")
                .is_some_and(|query| !query.is_null())))
        && let Some(version) = log.links().channel_version(computer)
        && let Some(reason) = neha::computer::app_observe_version_refusal(version)
    {
        return Ok(ApprovalPlan::Refuse(reason));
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
    // A form a prefix cannot judge must not slip through the Hosted early
    // allow: a compound command can miss the prefix of an Ask rule it must
    // still respect. The ordinary rule logic below answers it.
    // On an SSH Computer only a rule bound to that Computer takes part in the
    // judgement, and the target is the path the host really reaches.
    // A safe form that a stored Allow rule matches is already judged: the
    // Allow matcher rejects every compound form and accepts a read-only
    // pipeline only for its safe first stage, so a wider Ask rule must not
    // force that pipeline back to a card. A compound form still matches no
    // Allow rule and keeps the ambiguous guard below.
    // Only an Allow rule with a command prefix went through that safe-form
    // check. A whole-tool Allow (no prefix) matches every shell action, so it
    // must never make a compound form look judged for a wider Ask rule.
    let safe_allow_form = matches!(
        call.tool.as_str(),
        neha_loop::tools::SHELL | neha_loop::tools::PROCESS_START
    ) && matching
        .iter()
        .any(|rule| rule.effect == RuleEffect::Allow && rule.command_prefix.is_some());
    let ambiguous_form = if ssh {
        // The SSH guard asks for every execution and write by itself, so no
        // Ask rule signals that a form defeats a prefix. A lasting Allow rule
        // for one command (`ls`) must not cover a compound one (`ls; rm -rf /`):
        // the guard checks the shell form whether or not a rule exists.
        ((ssh_guard && ambiguous_ssh_shell(call))
            || ambiguous_rule_at(judged, &covering, judged_cwd, style))
            && !safe_allow_form
    } else {
        ambiguous_rule_at(call, &tool_rules, log.cwd.as_deref(), style) && !safe_allow_form
    };
    // Blind typing a secret into a screen or desktop app resolves every named
    // entry before Approval. Current-Run submissions and grants were just
    // authorized by the User for this Run; pre-existing saved entries ask a
    // one-time confirmation so untrusted screen content cannot silently
    // exfiltrate saved passwords.
    let secret_fills = screen_secret_fills(call);
    if !secret_fills.is_empty()
        && let Some(version) = log.links().channel_version(computer)
        && let Some(reason) = neha::computer::secret_screen_version_refusal(version)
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
        if let Err(reason) = neha_vault::resolve_secret_field_key(
            entry_name,
            entry.entry_schema().as_ref(),
            field.as_deref(),
        ) {
            return Ok(ApprovalPlan::Refuse(reason));
        }
        let authorized_in_run = entry.ephemeral_run == Some(log.run)
            || match run_vault_requests {
                Some(requests) => requests.iter().any(|request| {
                    request.run == log.run
                        && ((request.saved && request.request == entry.entry)
                            || request.granted_entry == Some(entry.entry))
                }),
                None => false,
            };
        if !authorized_in_run {
            forced_secret_fill = true;
        }
    }
    let identity = script.as_ref().map(ScriptCall::identity);
    if local {
        // A Local Computer now runs natively as its owner. Folder Grants and
        // read grants no longer fence anything here: the per-machine execution
        // policy, the ownership/attendance boundaries, and the external-taint
        // Auto-review check below are the whole decision. Hosted and SSH
        // Computers keep their existing rules and grant cards untouched.
        let policy = state.effective_local_execution_policy(&computer_view);
        // A 1:1 Chat and a non-public single-owner Group or Board carry the
        // same trust. A shared container, another User's message, and an
        // unattended Run never take the owner's Allow shortcut.
        let solo = tier != neha_record::state::LocalTrustTier::Shared;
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
                    crate::approval::is_read_only_shell_command_for(command, style)
                });
        // An application action changes the desktop, so it follows the same
        // per-machine policy and external-taint boundary as a shell command.
        // `app_windows` and `app_observe` are reads like `read_file`.
        let changes_machine = matches!(
            call.tool.as_str(),
            neha_loop::tools::WRITE_FILE
                | neha_loop::tools::RUN_SKILL_SCRIPT
                | neha_loop::tools::PROCESS_START
                | neha_loop::tools::TRANSFER_FILE
                | neha_loop::tools::SHELL
        ) || (app_tool && !neha::tool::is_app_read(&call.tool));
        let tainted_mutation =
            changes_machine && (call.tool != neha_loop::tools::SHELL || !read_only_shell);
        let local_dispatched = || Dispatched {
            script: identity.clone(),
            mcp: None,
            computer: (computer != home).then_some(computer),
            effective_arguments: None,
        };
        let attended = state.attended_for_management(&run);
        let local_card = |reason: ApprovalReason,
                          lasting: Option<ApprovalScope>,
                          auto_review: bool,
                          review_only: bool| {
            // A Run nobody watches may not answer a rule, review, or
            // first-use card with persistent whole-machine trust. The
            // owner's watched and scheduled solo Runs may; the schedule's
            // cards carry only narrowed scopes, never whole-machine trust.
            // The machine owner's first-use answer in a shared Group may
            // still set that machine's policy, as before.
            let may_last = owner_trusted || (reason == ApprovalReason::FirstUseLocal && attended);
            let lasting = if may_last { lasting } else { None };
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
                review_only,
                dispatched: local_dispatched(),
                outgoing_draft: None,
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
            let lasting = owner_trusted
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
                review_only: false,
                dispatched: local_dispatched(),
                outgoing_draft: None,
            })));
        }
        if forced_secret_fill {
            // Blind-typing a saved Vault secret never reaches a review Model:
            // it is a hard line answered by the User once.
            return Ok(local_card(ApprovalReason::Review, None, false, false));
        }
        if app_tool && !state.attended_for_management(&run) {
            // App control is offered only to the machine owner while a person
            // watches the Run: an unattended Run cannot leave a card waiting
            // for a driver nobody will watch.
            return Ok(ApprovalPlan::Refuse(
                "app control requires the machine owner watching this conversation".to_owned(),
            ));
        }
        // Another User's Local action waits for the machine's owner every
        // time: the consent sets belong to the owner's own conversations, and
        // another User's answer never lets it run or makes it reviewable.
        if run.acting != computer_view.owner {
            if first_use {
                return Ok(local_card(
                    ApprovalReason::FirstUseLocal,
                    None,
                    false,
                    false,
                ));
            }
            return Ok(local_card(ApprovalReason::Review, None, false, false));
        }
        // A read changes nothing: it follows the stored rules and the
        // machine's first-use question, never a mutation boundary. Minimal
        // prompts skips the owner's first-use question for a paired Local
        // Computer in the watched solo conversation.
        if !changes_machine {
            let first_use_read =
                first_use && policy == LocalExecutionPolicy::AskFirst && !never_ask;
            if first_use_read {
                if scheduled {
                    // Auto review leaves the owner's own scheduled reads and
                    // read-only commands card-free; Standard asks with a
                    // narrowed rule card instead of a first-use boundary.
                    if approval_mode == neha::record::ApprovalMode::Auto {
                        return Ok(ApprovalPlan::Allow(local_dispatched()));
                    }
                    return Ok(local_card(
                        ApprovalReason::Rule,
                        lasting_scope_at(judged, judged_cwd, style),
                        false,
                        false,
                    ));
                }
                return Ok(local_card(
                    ApprovalReason::FirstUseLocal,
                    Some(ApprovalScope::LocalComputer { computer }),
                    false,
                    false,
                ));
            }
            return Ok(ApprovalPlan::Allow(local_dispatched()));
        }
        // (b2) The owner's own scheduled Run follows three explicit modes:
        // Auto review hands every mutation (and never a read-only command) to
        // the reviewer against the schedule prompt; Minimal prompts runs
        // routines silently after the hard red lines above; Standard reuses
        // the owner's Allow rules and otherwise asks with a narrowed rule
        // card that "Always allow" can keep. It never raises a FirstUseLocal,
        // FirstScriptRun, or Review card, and never offers whole-machine
        // lasting trust.
        if scheduled {
            if approval_mode == neha::record::ApprovalMode::Auto {
                if !tainted_mutation {
                    return Ok(ApprovalPlan::Allow(local_dispatched()));
                }
                return Ok(local_card(
                    ApprovalReason::Rule,
                    lasting_scope_at(judged, judged_cwd, style),
                    true,
                    false,
                ));
            }
            if never_ask && policy == LocalExecutionPolicy::Allow {
                return Ok(ApprovalPlan::Allow(local_dispatched()));
            }
            if rule_decision == Some(Decision::Allow) {
                return Ok(ApprovalPlan::Allow(local_dispatched()));
            }
            return Ok(local_card(
                ApprovalReason::Rule,
                lasting_scope_at(judged, judged_cwd, style),
                false,
                false,
            ));
        }
        // A first use the owner must answer is a hard human boundary: external
        // taint can only tighten an approval, never turn this card into an
        // auto-reviewed one. Minimal prompts skips the first-use card of a
        // paired Local Computer only in the owner's watched solo conversation.
        // When the owner already configured this Local Computer to `Allow`
        // ("Run directly"), a solo `ProcessEvent` wake is past the first-use
        // gate and continues to the unattended/tainted boundary below instead
        // of trapping every wake in a non-persisting `FirstUseLocal` loop.
        let process_wake_allowed = run.origin == neha::record::RunOrigin::ProcessEvent
            && policy == LocalExecutionPolicy::Allow;
        let first_use_card = first_use
            && (!solo
                || policy == LocalExecutionPolicy::AskFirst
                || (!watched && !process_wake_allowed))
            && !never_ask;
        if first_use_card {
            return Ok(local_card(
                ApprovalReason::FirstUseLocal,
                Some(ApprovalScope::LocalComputer { computer }),
                false,
                false,
            ));
        }
        // A script's first run is a hard human boundary too. Only the cautious
        // AskEvery policy in the owner's watched, solo conversation reaches
        // it; a shared or unattended Run keeps its own boundary card below.
        if script_first
            && !explicit_ask
            && watched
            && solo
            && policy == LocalExecutionPolicy::AskEvery
            && rule_decision.is_none()
            && !never_ask
        {
            return Ok(local_card(
                ApprovalReason::FirstScriptRun,
                lasting_scope_at(judged, judged_cwd, style),
                false,
                false,
            ));
        }
        // (c) A shared container never inherits the owner's Allow shortcut:
        // an execution or write there needs the first-use answer or a
        // one-time confirmation, and never makes a lasting rule.
        if !solo {
            return Ok(local_card(ApprovalReason::Review, None, true, false));
        }
        // (d) An unattended Run never takes the machine's Allow policy or a
        // retired first-use consent as a silent pass, even in the owner's
        // solo conversation. Its stored Allow rules still decide; otherwise
        // the mutation asks, and a configured reviewer may judge it.
        if !watched {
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
                return Ok(local_card(ApprovalReason::Review, None, true, false));
            }
            // A handoff needs its stored rule: neither machine policy passes
            // silently here.
            return match rule_decision {
                Some(Decision::Allow) => Ok(ApprovalPlan::Allow(local_dispatched())),
                _ => Ok(local_card(ApprovalReason::Rule, None, true, false)),
            };
        }
        // (f) The owner's per-machine policy for a clean Run the boundaries
        // above did not catch: the owner's watched, solo conversation.
        let machine_allows = match policy {
            LocalExecutionPolicy::Allow | LocalExecutionPolicy::AskFirst => true,
            LocalExecutionPolicy::AskEvery | LocalExecutionPolicy::Disabled => {
                matches!(rule_decision, Some(Decision::Allow)) || never_ask
            }
        };
        // A transfer whose source is an un-first-used AskFirst Local Computer
        // asks its source once when the target would otherwise allow the copy.
        if machine_allows
            && call.tool == neha_loop::tools::TRANSFER_FILE
            && let Some(source) = transfer_source_first_use
        {
            return Ok(local_card(
                ApprovalReason::FirstUseLocal,
                Some(ApprovalScope::LocalComputer { computer: source }),
                false,
                false,
            ));
        }
        // External taint no longer adds a human card under Standard or
        // Minimal prompts. Under Auto review, a mutation the machine's policy
        // or rules would allow is reviewed silently; an error, timeout, or
        // unavailable reviewer falls back to Standard and allows it.
        if approval_mode == neha::record::ApprovalMode::Auto
            && external
            && tainted_mutation
            && machine_allows
        {
            return Ok(local_card(ApprovalReason::Review, None, true, true));
        }
        if machine_allows {
            return Ok(ApprovalPlan::Allow(local_dispatched()));
        }
        // AskEvery without an allow rule asks a consequential card: Minimal
        // prompts already skipped it, Standard asks the User, and Auto review
        // may judge it and fails closed on error. An explicit Ask rule was
        // already answered above, so no other rule decision reaches here.
        return Ok(local_card(
            ApprovalReason::Rule,
            lasting_scope_at(judged, judged_cwd, style),
            true,
            false,
        ));
    }
    if !local
        && !ssh_guard
        && !explicit_ask
        && !ambiguous_form
        && !forced_secret_fill
        && !unnamed_ask
    {
        if call.tool == neha_loop::tools::TRANSFER_FILE
            && let Some(source) = transfer_source_first_use
        {
            let lasting_scope = state
                .attended_for_management(&run)
                .then_some(ApprovalScope::LocalComputer { computer: source });
            let lasting_scope_display = lasting_scope.as_ref().map(display_scope);
            return Ok(ApprovalPlan::Wait(Box::new(ApprovalCard {
                bot: bot.id,
                computer,
                path_style: style,
                chat: run.chat,
                reason: ApprovalReason::FirstUseLocal,
                ambiguous: false,
                rule: None,
                lasting_scope,
                lasting_scope_display,
                grant_folder: None,
                read_grant_folder: None,
                transfer_from,
                cwd: approval_card_cwd(call, base_cwd.as_deref(), style),
                ssh_settings: None,
                transfer_from_settings: transfer_from_settings.clone(),
                auto_review: false,
                review_only: false,
                dispatched: Dispatched {
                    script: identity,
                    mcp: None,
                    computer: (computer != home).then_some(computer),
                    effective_arguments: None,
                },
                outgoing_draft: None,
            })));
        }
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
            effective_arguments: None,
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
        crate::approval::folder_holds_denied(folder, read_isolation.as_ref(), style)
    });
    // A daemon that manages workspaces serves the Bot its locked folder under
    // the live Workspace the Run pinned or the greeting reported; an older one
    // serves the Bot's identifier. Naming the wrong folder would raise or hide
    // a card for a path the machine already allows.
    let locked_folders = log
        .links()
        .channel_version(computer)
        .is_none_or(|version| version >= neha::computer::WORKSPACE_MANAGEMENT_VERSION);
    let bot_folder = if locked_folders {
        bot.effective_workspace_dir().into_owned()
    } else {
        bot.id.to_string()
    };
    let workspace = crate::computer_access::run_workspace(state, &run, computer, Some(log.links()));
    let read = read_grant_for(ReadTarget {
        access: &access,
        cwd: log.cwd.as_deref(),
        call,
        style,
        workspace: workspace.as_deref(),
        bot: &bot_folder,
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
    let (reason, rule, ambiguous) = if unnamed_ask {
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
        // The owner's "Run directly" policy covers this execution only on
        // their own solo machine, and only for watched or scheduled work. An
        // external-tainted write under Auto review still goes to the reviewer.
        let ssh_runtime_allows = owner_trusted
            && run.acting == computer_view.owner
            && neha_record::state::StateAccess::is_solo_owner_container(
                state, run.chat, run.acting,
            )
            && state.effective_local_execution_policy(&computer_view)
                == LocalExecutionPolicy::Allow;
        if ssh_runtime_allows {
            if approval_mode == neha::record::ApprovalMode::Auto && external {
                return Ok(ApprovalPlan::Wait(Box::new(ApprovalCard {
                    bot: bot.id,
                    computer,
                    path_style: style,
                    chat: run.chat,
                    reason: ApprovalReason::Review,
                    ambiguous: false,
                    rule: None,
                    lasting_scope: None,
                    lasting_scope_display: None,
                    grant_folder: None,
                    read_grant_folder: None,
                    transfer_from,
                    cwd: approval_card_cwd(call, base_cwd.as_deref(), style),
                    ssh_settings: computer_view.ssh.as_ref().map(|config| {
                        log.plane
                            .computer
                            .ssh_settings_digest(config, &computer_view.workspace)
                    }),
                    transfer_from_settings: transfer_from_settings.clone(),
                    auto_review: true,
                    review_only: true,
                    dispatched: Dispatched {
                        script: identity,
                        mcp: None,
                        computer: (computer != home).then_some(computer),
                        effective_arguments: None,
                    },
                    outgoing_draft: None,
                })));
            }
            return Ok(ApprovalPlan::Allow(Dispatched {
                script: identity,
                mcp: None,
                computer: (computer != home).then_some(computer),
                effective_arguments: None,
            }));
        }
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
                    effective_arguments: None,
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
    } else if forced_secret_fill {
        (ApprovalReason::Review, None, false)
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
                    effective_arguments: None,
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
            effective_arguments: None,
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
        review_only: false,
        dispatched: Dispatched {
            script: identity,
            mcp: None,
            computer: (computer != home).then_some(computer),
            effective_arguments: None,
        },
        outgoing_draft: None,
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
        let resolved = crate::approval::resolve_action_path_for(raw, base_cwd, style)
            .or_else(|| crate::approval::action_path_for(raw, style))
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
pub fn explicit_ask_rule_matches(
    state: &State,
    log: &RunLog<'_>,
    run: &neha_record::state::RunView,
    bot: &neha_record::state::BotView,
    call: &LoopCall,
) -> bool {
    let home = crate::computer_access::home_computer(run, bot);
    let Ok(computer) =
        crate::computer_access::resolve_tool_target(state, run, bot, &call.arguments)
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
        ssh.then(|| crate::approval::ssh_resolved_call(call, base_cwd.as_deref(), style));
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
    run: &neha_record::state::RunView,
    bot: &neha_record::state::BotView,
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
    let source = crate::computer_access::resolve_named_computer(state, run, bot, named)?;
    if source == destination {
        return Err("transfer_file needs two different Computers".to_owned());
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
    if let Err(error) = crate::computer_access::resolve_run_computer_use(state, run, bot, source) {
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
                .any(|root| crate::approval::under_root_for(to_path, root, destination_style))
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
                // The Bot's own folder is the one it works in: its locked
                // folder name, or its identifier for a Bot recorded before
                // folder names were locked.
                roots.push(format!(
                    "{}{separator}{}",
                    computer.workspace.trim_end_matches(['/', '\\']),
                    bot.effective_workspace_dir()
                ));
            }
            let absolute = to_path.starts_with('/')
                || to_path.starts_with('\\')
                || to_path.get(1..2) == Some(":");
            if absolute
                && !roots
                    .iter()
                    .any(|root| crate::approval::under_root_for(to_path, root, style))
            {
                return Err(format!(
                    "the Bot may not write {to_path} on that Computer; grant the folder before transferring"
                ));
            }
        }
    }
    Ok(source)
}
