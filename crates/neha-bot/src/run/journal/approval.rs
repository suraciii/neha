//! Approval decisions for Computer actions, scripts, and screens.
//!
//! The policy reads the projection and returns what the recorder must persist.
//! MCP first-call consent, Space management, and recovery identity checks keep
//! their own entry points.

use neha::computer::{
    APP_TARGET_UNKNOWN_REFUSAL, PROTECTED_APP_REFUSAL, ResolvedAppTarget, protected_credential_app,
};
use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::{
    ApprovalApp, ApprovalReason, ApprovalScope, LocalExecutionPolicy, RuleEffect, SshComputerConfig,
};
use neha_loop::{Decision, Dispatched, RecordedCall as LoopCall};
use serde_json::Value;

use crate::approval::{
    ReadDecision, ReadTarget, ScriptCall, ambiguous_rule_at, ambiguous_ssh_shell, decisive_rule,
    display_scope, grant_folder_for, lasting_scope_at, persistable_grant_for, read_grant_for,
    rule_matches_at_for_target, rule_specificity, script_call,
};
use neha_record::approval_text::AppApprovalContext;
use neha_record::state::{RuleView, State};

use super::RunLog;
pub use super::preflight::LOCAL_OWNER_ONLY_REFUSAL;
use super::preflight::{
    app_permission_sentence, check_app_and_secret_screen, check_target_capabilities,
    screen_secret_fills,
};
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
    /// The resolved application target or permission-guide sentence this card
    /// shows, when the call is an app tool or a system-permission guide.
    pub app_context: Option<AppApprovalContext>,
    /// The exact `http://` origin pinned by a one-time approval for a
    /// non-card Vault fill on an unencrypted page.
    pub http_fill_origin: Option<String>,
    /// The resolved application an AppAccess or AppForeground card asks about.
    pub app: Option<ApprovalApp>,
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
/// A clean owner Schedule skips its Local machine actions in the local planner
/// through its own `schedule_local_allows` rule (`Run directly`, a consented
/// `Ask once` Bot, or Minimal prompts), never through this generic skip, so
/// Space MCP, management, and Automation writes keep their cards.
pub fn minimal_prompts_may_skip(state: &State, run: &neha_record::state::RunView) -> bool {
    minimal_prompts_may_skip_with_taint(state, run, run.external_taint == Some(true))
}

/// Returns whether Minimal prompts may skip a routine card when the caller
/// knows the Run's live external taint.
///
/// External taint is still accepted by callers for future tightening; today
/// only `OwnerWatched` qualifies and it never skips a tainted Automation
/// create or update (that hard rule lives with the caller). A clean
/// `OwnerSchedule` never takes this generic skip; its local planner applies its
/// own policy, first-use consent, and Minimal-prompts predicate.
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

/// The refusal a resumed `ComputerPermission` answer gets on macOS when
/// replanning still finds an operating-system permission missing.
pub const COMPUTER_PERMISSION_STILL_MISSING_MACOS: &str = "The required macOS permission \
    (Accessibility or Screen Recording) is still not granted, so the action did not run. Ask \
    the user to enable it in macOS System Settings, then try again.";

/// The refusal a resumed `ComputerPermission` answer gets on Linux when
/// replanning still finds accessibility missing.
pub const COMPUTER_PERMISSION_STILL_MISSING_LINUX: &str = "Desktop accessibility (AT-SPI) is \
    still not enabled on this Linux computer, so the action did not run. Ask the user to enable \
    AT-SPI in desktop settings (and restart the daemon if needed), then try again.";

/// The refusal a resumed `ComputerPermission` answer gets when replanning
/// cannot identify the Computer's operating system.
pub const COMPUTER_PERMISSION_STILL_MISSING_UNKNOWN: &str = "The required operating-system \
    permission for app control is still not granted, so the action did not run. Ask the user to \
    grant it on the computer, then try again.";

/// Returns the refusal a resumed `ComputerPermission` answer gets when
/// replanning still finds the required access missing on this platform.
///
/// Windows has no permission switch for app control: a missing accessibility
/// observation means the interactive desktop is locked, so it shares the
/// locked-desktop refusal. An unknown platform gets a neutral refusal that
/// names no operating-system settings page.
#[must_use]
pub fn computer_permission_still_missing(
    platform_os: Option<&str>,
    is_windows: bool,
    computer_name: &str,
) -> String {
    if is_windows || platform_os == Some("windows") {
        return neha::computer::windows_desktop_locked_refusal(computer_name);
    }
    match platform_os {
        Some("macos") => COMPUTER_PERMISSION_STILL_MISSING_MACOS.to_owned(),
        Some("linux") => COMPUTER_PERMISSION_STILL_MISSING_LINUX.to_owned(),
        _ => COMPUTER_PERMISSION_STILL_MISSING_UNKNOWN.to_owned(),
    }
}

/// The refusal a resumed `ComputerPermission` answer gets when replanning finds
/// the permission granted but another human confirmation still required.
pub const COMPUTER_PERMISSION_RECONFIRM: &str = "The system permission is now granted, but \
    this action still needs the user's confirmation and did not run. Call the same tool again \
    to show the confirmation card.";

/// The refusal a resumed `ComputerPermission` answer gets when replanning names
/// a different Computer than the card the User answered.
pub const COMPUTER_PERMISSION_TARGET_CHANGED: &str =
    "the Computer this card named is no longer the action's target";

/// The refusal a resumed application-access answer gets when the application
/// is still not allowed after replanning.
pub const APP_ACCESS_STILL_MISSING: &str = "The User has not allowed this application yet, \
    so the action did not run. Call the same tool again to show the application approval card.";

/// The refusal a resumed foreground answer gets when the application still may
/// not come to the foreground after replanning.
pub const APP_FOREGROUND_STILL_MISSING: &str = "The User has not allowed this application to \
    come to the foreground yet, so the action did not run. Wait for the User or use a \
    background approach; do not retry activate.";

/// The refusal a resumed application answer gets when another human
/// confirmation is now required.
pub const APP_APPROVAL_RECONFIRM: &str = "This application action still needs the User's \
    confirmation and did not run. Call the same tool again to show the confirmation card.";

/// The exact foreground-step denial the Model reads after the User chooses to
/// handle that step themselves.
pub const FOREGROUND_USER_HANDLED_REFUSAL: &str = "The User chose to handle the foreground step \
    themselves. Wait for the User or use a background approach; do not retry activate.";

/// Returns the refusal for a call this Run already tried and the User denied.
fn denied_action_refusal(call: &LoopCall) -> String {
    let activates = call.tool == neha::tool::APP_ACT
        && call
            .arguments
            .get("actions")
            .and_then(Value::as_array)
            .is_some_and(|actions| {
                actions.iter().any(|action| {
                    action
                        .get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind.trim() == "activate")
                })
            });
    if activates {
        FOREGROUND_USER_HANDLED_REFUSAL.to_owned()
    } else {
        "You already tried this action and the user denied it. Do not retry it.".to_owned()
    }
}

/// Whether the Computer a resumed permission answer would dispatch to is the
/// one the User's card named.
///
/// `current_home` must be read from fresh state after the replan: a Bot that
/// moved while the replan awaited cannot let a stale Home pass this check.
pub fn permission_target_matches(
    dispatched_computer: Option<Id>,
    current_home: Id,
    approval_computer: Id,
) -> bool {
    dispatched_computer.unwrap_or(current_home) == approval_computer
}

/// Builds the system-permission guide card for one Local app call.
///
/// The card is a hard human wait: it offers no lasting answer, Auto review
/// never judges it, and Minimal prompts never skips it. Its summary is the
/// complete sentence the User reads, carried through `app_context`.
fn computer_permission_card(
    sentence: String,
    bot: Id,
    computer: Id,
    chat: Id,
    style: PathStyle,
    dispatched: Dispatched,
) -> Box<ApprovalCard> {
    Box::new(ApprovalCard {
        bot,
        computer,
        path_style: style,
        chat,
        reason: ApprovalReason::ComputerPermission,
        ambiguous: false,
        rule: None,
        lasting_scope: None,
        lasting_scope_display: None,
        grant_folder: None,
        read_grant_folder: None,
        transfer_from: None,
        cwd: None,
        ssh_settings: None,
        transfer_from_settings: None,
        auto_review: false,
        review_only: false,
        dispatched,
        outgoing_draft: None,
        http_fill_origin: None,
        app_context: Some(AppApprovalContext::Permission { sentence }),
        app: None,
    })
}

/// Whether the resolved application is a password manager or credential app.
///
/// `ResolvedAppTarget` intentionally carries only display-safe identity. The
/// canonical id is either a bundle id, an executable basename, or a normalized
/// `name:` fallback, so checking it in both identity positions covers every
/// representation the shared predicate knows without another protected-name
/// list here.
fn protected_app_target(target: &ResolvedAppTarget) -> bool {
    let canonical = target.canonical_app_id.as_str();
    protected_credential_app(Some(canonical), Some(canonical), &target.app_name).is_some()
}

/// Reads the rolling-upgrade gate before taking the State lock.
async fn app_policy_writable(log: &RunLog<'_>) -> Result<bool, LoopError> {
    log.store()
        .computer_app_policy_writable()
        .await
        .map_err(|error| LoopError::Record(error.to_string()))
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
    let app_policy_writable = if matches!(
        call.tool.as_str(),
        neha::tool::APP_OBSERVE | neha::tool::APP_ACT | neha::tool::APP_TYPE_SECRET
    ) {
        app_policy_writable(log).await?
    } else {
        false
    };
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
            app_policy_writable,
        )?
    };
    // Verify every Vault secret referenced by a blind-typing action opens and
    // fits within the typing limit before writing an Approval Card: the User
    // should never approve a call destined to fail on an unreadable or empty
    // entry. The unsealed value is dropped immediately and never retained here.
    if matches!(&plan, ApprovalPlan::Wait(_)) {
        for (entry_name, field) in screen_secret_fills(call) {
            if let Err(reason) = neha_vault::resolve_secret_field(
                log.store().backend(),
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
    // This synchronous compatibility entry point cannot query the backend's
    // reader-version gate. It keeps the pre-app-policy behavior; production
    // planning uses the asynchronous entry points, which read the gate.
    plan_approval_bound_with_taint(state, log, call, bound, None, false, None, false)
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
    let app_policy_writable = if matches!(
        call.tool.as_str(),
        neha::tool::APP_OBSERVE | neha::tool::APP_ACT | neha::tool::APP_TYPE_SECRET
    ) {
        app_policy_writable(log).await?
    } else {
        false
    };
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
        app_policy_writable,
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
        .processes()
        .background_process(computer, session.to_owned())
        .await
    {
        Ok(Some(row)) => {
            row.origin_message_id != message || origin == neha::record::RunOrigin::ProcessEvent
        }
        _ => false,
    }
}

/// The one approval policy, with optional evidence that the Run read outside
/// its target when the projection alone cannot prove it.
#[allow(clippy::too_many_arguments)]
fn plan_approval_bound_with_taint(
    state: &State,
    log: &RunLog<'_>,
    call: &LoopCall,
    bound: Option<(&SshComputerConfig, &str)>,
    outside_external: Option<&crate::computer_access::ResolvedOutsideTaint>,
    cross_run_background: bool,
    run_vault_requests: Option<&[neha_record::state::VaultRequestView]>,
    app_policy_writable: bool,
) -> Result<ApprovalPlan, LoopError> {
    // A denied call never asks again in the same Run: repeating it is refused
    // outright, so a Model cannot turn one denial into a loop of cards.
    if state.was_denied_in_run(log.run, &call.tool, call.server, &call.arguments) {
        return Ok(ApprovalPlan::Refuse(denied_action_refusal(call)));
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
    let computer = match crate::computer_access::resolve_call_target(
        state,
        &run,
        &bot,
        &call.tool,
        &call.arguments,
        log.links(),
    ) {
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
        computer_view.working_dir = workspace.to_owned();
    }
    // Phase 1 capability preflight: draining -> owner-only Local -> offline
    // Local. Runs strictly before `transfer_precheck` and before the
    // `local && PROCESS_STOP` early allow.
    if let Err(reason) = check_target_capabilities(
        state,
        log.plane.quota.as_ref(),
        log.links(),
        &run,
        &bot,
        &computer_view,
        call,
    ) {
        return Ok(ApprovalPlan::Refuse(reason));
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
                .ssh_settings_digest(config, &view.working_dir)
        })
    });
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
    let tier = if (local || ssh) && run.acting != computer_view.owner {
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
    // The machine's effective policy is read once so every Local shortcut
    // below agrees on the same answer.
    let policy = state.effective_local_execution_policy(&computer_view);
    // A lasting first-use consent covers this (Bot, acting User, Computer):
    // the owner's "Only {Bot}" answer or an explicit Computer Grant.
    let bot_first_use_consented = state.first_use_allowed(bot.id, log.acting, computer);
    // A Group's FirstUseLocal answer covers its own Run only, so it counts
    // beside the lasting first-use allowance and never writes one. The
    // process-write gate below uses it too: a background process outlives the
    // Run that started it, so a later Run on the same machine may not inherit
    // an answer that other Run received.
    let first_use = local && !bot_first_use_consented && !state.local_run_allowed(log.run);
    let approval_mode = state.approval_mode(log.acting);
    let never_ask = approval_mode == neha::record::ApprovalMode::NeverAsk
        && match tier {
            neha_record::state::LocalTrustTier::OwnerWatched => true,
            neha_record::state::LocalTrustTier::OwnerSchedule => !external,
            neha_record::state::LocalTrustTier::UnattendedExternal
            | neha_record::state::LocalTrustTier::Shared => false,
        };
    // The one authoritative predicate for a clean owner Schedule on a Local
    // Computer: `Run directly`, a consented `Ask once` Bot, or Minimal prompts
    // runs routine local work silently. External taint already downgraded the
    // tier above and stays a defensive guard here; hard boundaries, explicit
    // Ask rules, and `script_first_ask` are decided before this shortcut.
    let schedule_local_allows = !external
        && (policy == LocalExecutionPolicy::Allow
            || (policy == LocalExecutionPolicy::AskFirst && bot_first_use_consented)
            || never_ask);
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
            approved_http_origin: None,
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
            .is_absolute(&computer_view.working_dir)
            .then(|| computer_view.working_dir.clone());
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
                    approved_http_origin: None,
                },
                outgoing_draft: None,
                app_context: None,
                http_fill_origin: None,
                app: None,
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
        // machine in their solo container, or the Run is an owner-watched solo
        // Run that is either clean or on a non-`AskFirst` policy, it skips the
        // non-lasting `FirstUseLocal` trap here and continues to the policy
        // gate below (where an un-first-used clean `AskFirst` wake offers the
        // normal lasting `LocalComputer` first-use card).
        let solo_allow_process_wake = local
            && tier != neha_record::state::LocalTrustTier::Shared
            && run.origin == neha::record::RunOrigin::ProcessEvent
            && policy == LocalExecutionPolicy::Allow;
        let watched_fallthrough =
            watched && (!external || policy != LocalExecutionPolicy::AskFirst);
        if writes
            && cross_run_background
            && first_use
            && !never_ask
            && !scheduled
            && !solo_allow_process_wake
            && !watched_fallthrough
        {
            return Ok(process_card(
                ApprovalReason::FirstUseLocal,
                None,
                false,
                false,
            ));
        }
        // A shared, non-owner, or Watcher/unwatched process wake writes on the
        // strength of untrusted output, so it keeps a one-time Review card
        // (reviewable by Auto review in solo containers, human-only in shared
        // or non-owner containers). Owner-watched and owner-scheduled solo
        // space-owned wakes fall through to the standard Local/Hosted
        // execution gate below; a Run's own external read alone never raises
        // a hard card for the owner's work.
        if call.tool == neha_loop::tools::PROCESS_WRITE
            && run.origin == neha::record::RunOrigin::ProcessEvent
            && !(watched || scheduled)
        {
            let solo = tier != neha_record::state::LocalTrustTier::Shared;
            return Ok(process_card(ApprovalReason::Review, None, solo, false));
        }
        // A background write on a Local Computer keeps every gate its process
        // start had: another User's one-time confirmation, the owner's
        // per-machine policy, a shared container, and an unattended Run.
        if local && writes {
            let solo = tier != neha_record::state::LocalTrustTier::Shared;
            // The owner's own Schedule has its own three-mode rule below; the
            // owner's watched solo work keeps the attended policy shortcut.
            if scheduled {
                if cross_run_background && first_use && !schedule_local_allows {
                    return Ok(process_card(
                        ApprovalReason::Rule,
                        lasting_scope_at(judged, judged_cwd, style),
                        false,
                        false,
                    ));
                }
                // A clean owner Schedule runs silently in every mode through
                // the shared local predicate: Run directly, a consented Ask
                // once Bot, or Minimal prompts. An externally tainted Schedule
                // lost its OwnerSchedule tier above and keeps the fail-closed
                // reviewer card below; `!external` stays as a defensive guard.
                if schedule_local_allows {
                    return Ok(ApprovalPlan::Allow(Dispatched {
                        script: None,
                        mcp: None,
                        computer: (computer != home).then_some(computer),
                        effective_arguments: None,
                        approved_http_origin: None,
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
                        approved_http_origin: None,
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
                    approved_http_origin: None,
                }));
            }
            if never_ask {
                return Ok(ApprovalPlan::Allow(Dispatched {
                    script: None,
                    mcp: None,
                    computer: (computer != home).then_some(computer),
                    effective_arguments: None,
                    approved_http_origin: None,
                }));
            }
            return Ok(process_card(ApprovalReason::Rule, None, true, false));
        }
        return Ok(ApprovalPlan::Allow(Dispatched {
            script: None,
            mcp: None,
            computer: (computer != home).then_some(computer),
            effective_arguments: None,
            approved_http_origin: None,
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
                    .ssh_settings_digest(config, &computer_view.working_dir)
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
            http_fill_origin: None,
            dispatched: Dispatched {
                script: Some(resolved.identity()),
                mcp: None,
                computer: (computer != home).then_some(computer),
                effective_arguments: None,
                approved_http_origin: None,
            },
            app_context: None,
            app: None,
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
    // Phase 2 capability preflight: app control (`offers_apps`) and blind
    // Vault secret typing (Vault entry & field-key validation).
    let super::preflight::AppSecretPreflight {
        forced_secret_fill,
        http_fill_origin,
    } = match check_app_and_secret_screen(
        state,
        log.links(),
        log.acting,
        log.bot,
        log.run,
        &computer_view,
        call,
        run_vault_requests,
    ) {
        Ok(preflight) => preflight,
        Err(reason) => return Ok(ApprovalPlan::Refuse(reason)),
    };
    let app_tool = neha::tool::is_app_tool(&call.tool);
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
    let identity = script.as_ref().map(ScriptCall::identity);
    if local {
        // A Local Computer now runs natively as its owner. Folder Grants and
        // read grants no longer fence anything here: the per-machine execution
        // policy, the ownership/attendance boundaries, and the external-taint
        // Auto-review check below are the whole decision. Hosted and SSH
        // Computers keep their existing rules and grant cards untouched.
        // A 1:1 Chat and a non-public single-owner Group or Board carry the
        // same trust. A shared container, another User's message, and an
        // unattended Run never take the owner's Allow shortcut.
        let solo = tier != neha_record::state::LocalTrustTier::Shared;
        // The policy dimension: every execution or write changes the machine,
        // including a shell pipeline the classifier proves read-only (it still
        // starts a process). The taint dimension is narrower: a read-only
        // pipeline, and a skill script its installed manifest declares
        // `readOnly` for the exact bytes this call would run, produce no
        // effect an injected instruction could use. One authority answers
        // both proofs, so no other tool can borrow one.
        let read_only_call =
            crate::approval::call_is_read_only(state, script.as_ref(), call, style);
        // An application action changes the desktop, so it follows the same
        // per-machine policy and external-taint boundary as a shell command.
        // `app_windows` and `app_observe` are reads like `read_file`.
        let changes_machine = matches!(
            call.tool.as_str(),
            neha_loop::tools::WRITE_FILE
                | neha_loop::tools::EDIT_FILE
                | neha_loop::tools::RUN_SKILL_SCRIPT
                | neha_loop::tools::PROCESS_START
                | neha_loop::tools::TRANSFER_FILE
                | neha_loop::tools::SHELL
                | neha::tool::DOCUMENT_CONVERT
                | neha::tool::DOCUMENT_RECALCULATE
        ) || (app_tool && !neha::tool::is_app_read(&call.tool));
        // A read-only proof relaxes only this dimension. `changes_machine`
        // stays true, so the machine's own `Allow`/`Ask` policy still judges
        // the call, and the `alwaysAsk`/outgoing-draft gate above already
        // asked before any shortcut.
        let tainted_mutation = changes_machine && !read_only_call;
        // A declared-read-only Skill script is a taint proof only: the
        // manifest says the bytes change nothing, never that the machine's
        // policy or the User's first-run consent already covers the
        // execution. A read-only shell pipeline is different: the Space's
        // own classifier proves a command the machine's policy still judges,
        // and a Watcher's fixed `cat` check must keep running. The two proofs
        // therefore stay apart where a no-mutation shortcut would otherwise
        // decide policy or first-run questions.
        let read_only_script = call.tool == neha_loop::tools::RUN_SKILL_SCRIPT && read_only_call;
        let local_dispatched = || Dispatched {
            script: identity.clone(),
            mcp: None,
            computer: (computer != home).then_some(computer),
            effective_arguments: None,
            approved_http_origin: None,
        };
        // A Windows desktop that is locked cannot be operated by an app call:
        // refuse outright with the shared lock sentence instead of a
        // permission-guide card the User could never satisfy.
        let links = log.links();
        if app_tool
            && neha::computer::is_windows_platform(
                links.platform_os(computer),
                links.path_style(computer),
            )
            && links.permission_granted(computer, "accessibility") != Some(true)
        {
            return Ok(ApprovalPlan::Refuse(
                neha::computer::windows_desktop_locked_refusal(&computer_view.name),
            ));
        }
        // A Local app call whose operating-system permission is still missing
        // stops at a permission guide card before any first-use, rule, review,
        // or prompt-mode decision. The card is a hard human wait: Minimal
        // prompts never skips it and Auto review never judges it.
        if app_tool
            && let Some(sentence) =
                app_permission_sentence(log.links(), computer, &computer_view.name, call)
        {
            return Ok(ApprovalPlan::Wait(computer_permission_card(
                sentence,
                bot.id,
                computer,
                run.chat,
                style,
                local_dispatched(),
            )));
        }
        let app_context = app_tool
            .then(|| {
                log.links()
                    .resolve_app_target(computer, log.bot, &call.arguments)
            })
            .flatten()
            .map(AppApprovalContext::Target);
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
            let may_last = owner_trusted
                || (matches!(
                    reason,
                    ApprovalReason::FirstUseLocal
                        | ApprovalReason::AppAccess
                        | ApprovalReason::AppForeground
                ) && attended
                    && log.acting == computer_view.owner);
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
                app_context: app_context.clone(),
                http_fill_origin: http_fill_origin.clone(),
                app: None,
            }))
        };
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
        // Per-application consent is a hard human boundary after the
        // non-owner refusal and before the explicit Ask/ambiguous/secret-fill
        // red lines and the ordinary Local first-use, read-only, machine-policy,
        // Minimal, and Auto-review paths. Its Allow re-plans (like the system
        // permission guide), so those red lines still ask before dispatch and
        // a hard-line answer never strands an ungranted application. An older
        // reader floor skips it entirely so a rolling upgrade keeps the
        // previous behavior until every reader can replay the new events.
        if app_policy_writable
            && matches!(
                call.tool.as_str(),
                neha::tool::APP_OBSERVE | neha::tool::APP_ACT | neha::tool::APP_TYPE_SECRET
            )
        {
            let Some(target) = log
                .links()
                .resolve_app_target(computer, log.bot, &call.arguments)
            else {
                return Ok(ApprovalPlan::Refuse(APP_TARGET_UNKNOWN_REFUSAL.to_owned()));
            };
            if protected_app_target(&target) {
                return Ok(ApprovalPlan::Refuse(PROTECTED_APP_REFUSAL.to_owned()));
            }
            let grant = computer_view
                .app_grants
                .iter()
                .find(|grant| grant.app_id == target.canonical_app_id);
            let authorized = grant.is_some()
                || state.app_run_allowed(log.run, computer, &target.canonical_app_id);
            let app_card =
                |reason: ApprovalReason, also_allow_local: bool, allow_foreground: bool| {
                    let app = ApprovalApp {
                        app_id: target.canonical_app_id.clone(),
                        app_name: target.app_name.clone(),
                        window_title: target.window_title.clone(),
                        also_allow_local,
                    };
                    // Application consent follows the same lasting rule as
                    // every other Local card: only the owner's watched or
                    // scheduled work (or their own attended answer) may make a
                    // machine-level grant. An unattended Run gets a one-time
                    // card with no lasting range.
                    let may_last = owner_trusted || (attended && log.acting == computer_view.owner);
                    let lasting_scope = may_last.then(|| ApprovalScope::AppGrant {
                        computer,
                        app_id: app.app_id.clone(),
                        app_name: app.app_name.clone(),
                        allow_foreground,
                        also_allow_local,
                    });
                    let lasting_scope_display = lasting_scope.as_ref().map(display_scope);
                    ApprovalPlan::Wait(Box::new(ApprovalCard {
                        bot: bot.id,
                        computer,
                        path_style: style,
                        chat: run.chat,
                        reason,
                        ambiguous: false,
                        rule: None,
                        lasting_scope,
                        lasting_scope_display,
                        grant_folder: None,
                        read_grant_folder: None,
                        transfer_from: None,
                        cwd: None,
                        ssh_settings: None,
                        transfer_from_settings: None,
                        auto_review: false,
                        review_only: false,
                        dispatched: local_dispatched(),
                        outgoing_draft: None,
                        app_context: Some(AppApprovalContext::Target(target.clone())),
                        app: Some(app),
                        http_fill_origin: None,
                    }))
                };
            if !authorized {
                // The first application answer can settle the machine's first
                // use too. Returning here prevents a second FirstUseLocal card.
                let also_allow_local = first_use && policy == LocalExecutionPolicy::AskFirst;
                let allow_foreground = grant.is_some_and(|grant| grant.allow_foreground);
                return Ok(app_card(
                    ApprovalReason::AppAccess,
                    also_allow_local,
                    allow_foreground,
                ));
            }
            if target.has_activate
                && computer_view.require_foreground_consent.unwrap_or(true)
                && !grant.is_some_and(|grant| grant.allow_foreground)
                && !state.app_foreground_run_allowed(log.run, computer, &target.canonical_app_id)
            {
                return Ok(app_card(ApprovalReason::AppForeground, false, true));
            }
        }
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
            // unattended Run's answer or a forced secret blind-fill never lasts.
            let lasting = (!forced_secret_fill && owner_trusted)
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
                app_context: app_context.clone(),
                http_fill_origin: http_fill_origin.clone(),
                app: None,
            })));
        }
        if forced_secret_fill {
            // Blind-typing a saved Vault secret never reaches a review Model:
            // it is a hard line answered by the User once.
            return Ok(local_card(ApprovalReason::Review, None, false, false));
        }
        // A declared-read-only Skill script still owes the machine's own
        // consent. A lasting `Allow` rule for the exact skill and script is
        // the User's explicit answer and covers it; without one, `Ask every
        // time` asks before this execution exactly as it does in the owner's
        // watched Run, and a script the acting User has never run keeps its
        // first-run confirmation. Both are policy and consent questions, not
        // taint questions, so the read-only proof may not answer them.
        let script_allow_rule = rule_decision == Some(Decision::Allow);
        let script_first_ask = read_only_script && script_first && !script_allow_rule;
        let script_policy_asks =
            read_only_script && policy == LocalExecutionPolicy::AskEvery && !script_allow_rule;
        // A read changes nothing: it follows the stored rules and the
        // machine's first-use question, never a mutation boundary. Minimal
        // prompts skips the owner's first-use question for a paired Local
        // Computer in the watched solo conversation; a solo ProcessEvent wake
        // for the same owner never traps read-only checks in an un-persisting
        // FirstUseLocal card either.
        let minimal_solo_process_wake = approval_mode == neha::record::ApprovalMode::NeverAsk
            && solo
            && run.origin == neha::record::RunOrigin::ProcessEvent;
        if !changes_machine {
            // Listing open windows is read-only discovery with protected
            // credential apps already filtered out. Skipping `FirstUseLocal`
            // in the owner's solo conversation lets the very first
            // `app_observe` merge machine first-use and application access into
            // a single card instead of double-popping; shared Groups keep their
            // `FirstUseLocal` trust boundary.
            let app_window_discovery = app_policy_writable
                && call.tool == neha::tool::APP_WINDOWS
                && attended
                && solo
                && run.acting == computer_view.owner;
            let first_use_read = first_use
                && policy == LocalExecutionPolicy::AskFirst
                && !never_ask
                && !minimal_solo_process_wake
                && !app_window_discovery;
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
        // (b2) The owner's own scheduled Run follows one authoritative local
        // predicate for routine work: a Local Computer set to Run directly, an
        // Ask once Bot the owner already confirmed, or Minimal prompts runs a
        // clean schedule silently. Under Auto review the remaining mutations
        // go to the reviewer against the schedule prompt, and a
        // declared-read-only script whose machine asks every time keeps its
        // card too. Otherwise Standard and Minimal prompts reuse the owner's
        // Allow rules and otherwise ask with a narrowed rule card that
        // "Always allow" can keep. It never raises a FirstUseLocal or Review
        // card, and never offers whole-machine lasting trust. A script the
        // acting User never ran keeps its first-run confirmation here in
        // Standard and Auto review (only Minimal prompts skips it): the
        // manifest's read-only declaration vouches for the bytes, never for the
        // User's consent to run this plugin.
        if scheduled {
            if script_first_ask && !never_ask {
                return Ok(local_card(
                    ApprovalReason::FirstScriptRun,
                    lasting_scope_at(judged, judged_cwd, style),
                    false,
                    false,
                ));
            }
            if transfer_source_first_use.is_some() {
                return Ok(local_card(ApprovalReason::Rule, None, false, false));
            }
            if approval_mode == neha::record::ApprovalMode::Auto {
                // The read-only proof skips only the taint card (a read-only
                // shell pipeline here). The machine's own `AskEvery` policy
                // still asks before a declared-read-only script runs.
                // A clean Schedule allowed by the shared local predicate (Run
                // directly or a consented Ask once Bot) also runs silently
                // under Auto review, matching Standard and Minimal prompts.
                if schedule_local_allows {
                    return Ok(ApprovalPlan::Allow(local_dispatched()));
                }
                if !tainted_mutation && !script_policy_asks {
                    return Ok(ApprovalPlan::Allow(local_dispatched()));
                }
                return Ok(local_card(
                    ApprovalReason::Rule,
                    lasting_scope_at(judged, judged_cwd, style),
                    true,
                    false,
                ));
            }
            if schedule_local_allows {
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
        // ("Run directly"), or uses Minimal prompts on a proven read-only
        // shell command (never a declared-read-only Skill script, whose
        // manifest vouches only for taint, not machine consent), a solo
        // `ProcessEvent` wake is past the first-use gate and continues to the
        // unattended/tainted boundary below instead of trapping every wake in
        // a non-persisting `FirstUseLocal` loop.
        let process_wake_allowed = run.origin == neha::record::RunOrigin::ProcessEvent
            && (policy == LocalExecutionPolicy::Allow
                || (minimal_solo_process_wake && !tainted_mutation && !read_only_script));
        let first_use_card = first_use
            && (!solo
                || (!process_wake_allowed
                    && (policy == LocalExecutionPolicy::AskFirst || !watched)))
            && !never_ask;
        if first_use_card {
            return Ok(local_card(
                ApprovalReason::FirstUseLocal,
                Some(ApprovalScope::LocalComputer { computer }),
                false,
                false,
            ));
        }
        // A script's first run is a hard human boundary too. In the owner's
        // watched, solo conversation only the cautious AskEvery policy reaches
        // it; a declared-read-only script already raised it above for an
        // unattended or scheduled Run, and a shared container keeps its own
        // boundary card below.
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
        // (c0) An unattended Run raises the same first-run confirmation for a
        // declared-read-only script: the declaration proves the bytes change
        // nothing, never that the acting User let this plugin run. Only a
        // lasting `Allow` rule for the exact script already covers it, and the
        // card never offers a lasting scope to a Run nobody watches.
        if !watched && solo && script_first_ask {
            return Ok(local_card(
                ApprovalReason::FirstScriptRun,
                None,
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
            // check keeps running without a card. A declared-read-only script
            // is an execution the machine's own policy still judges, and the
            // first-run boundary above already answered an unconfirmed one, so
            // this shortcut covers it only when the machine does not ask every
            // time (a lasting `Allow` rule for the script is that machine's
            // consent) — otherwise it falls to the cards below.
            if !tainted_mutation && !script_policy_asks {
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
                    approved_http_origin: None,
                },
                outgoing_draft: None,
                app_context: None,
                http_fill_origin: None,
                app: None,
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
            approved_http_origin: None,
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
    // The daemon serves the Bot its locked folder under the live Workspace
    // the Run pinned or the greeting reported.
    let bot_folder = bot.effective_workspace_dir().into_owned();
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
                            .ssh_settings_digest(config, &computer_view.working_dir)
                    }),
                    transfer_from_settings: transfer_from_settings.clone(),
                    auto_review: true,
                    review_only: true,
                    dispatched: Dispatched {
                        script: identity,
                        mcp: None,
                        computer: (computer != home).then_some(computer),
                        effective_arguments: None,
                        approved_http_origin: None,
                    },
                    outgoing_draft: None,
                    app_context: None,
                    http_fill_origin: None,
                    app: None,
                })));
            }
            return Ok(ApprovalPlan::Allow(Dispatched {
                script: identity,
                mcp: None,
                computer: (computer != home).then_some(computer),
                effective_arguments: None,
                approved_http_origin: None,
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
                    approved_http_origin: None,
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
                    approved_http_origin: None,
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
            approved_http_origin: None,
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
        // A system-permission guide only allows the one call that waited for
        // it; it never becomes a lasting rule or a machine policy.
        ApprovalReason::ComputerPermission => None,
        // AppAccess and AppForeground return their own cards above, before the
        // generic Local/Hosted/SSH card path.
        ApprovalReason::AppAccess | ApprovalReason::AppForeground => None,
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
                .ssh_settings_digest(config, &computer_view.working_dir)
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
            approved_http_origin: None,
        },
        outgoing_draft: None,
        app_context: None,
        http_fill_origin,
        app: None,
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
    // Fail closed if the target cannot be resolved: never treat an unresolved
    // or newly ambiguous target as free of Ask rules.
    let Ok(computer) = crate::computer_access::resolve_call_target(
        state,
        run,
        bot,
        &call.tool,
        &call.arguments,
        log.links(),
    ) else {
        return true;
    };
    explicit_ask_rule_matches_on(state, log, run, bot, computer, call)
}

/// Returns whether one call on a sealed target Computer matches a stored Ask
/// rule.
///
/// Auto review calls this with `card.computer` so a second Computer coming
/// online or changing name while the reviewer thought can never redirect or
/// skip the explicit Ask rules of the Computer `card.dispatched` targets.
pub fn explicit_ask_rule_matches_on(
    state: &State,
    log: &RunLog<'_>,
    run: &neha_record::state::RunView,
    bot: &neha_record::state::BotView,
    computer: Id,
    call: &LoopCall,
) -> bool {
    let home = crate::computer_access::home_computer(run, bot);
    let Some(computer_view) = state.computers.get(&computer) else {
        return true;
    };
    let ssh = computer_view.kind == "ssh";
    let style = log.links().path_style(computer);
    let base_cwd: Option<String> = if ssh {
        let workspace = style
            .is_absolute(&computer_view.working_dir)
            .then(|| computer_view.working_dir.clone());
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
                && !computer.working_dir.is_empty()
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
                    computer.working_dir.trim_end_matches(['/', '\\']),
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_system_permission_card_is_a_one_time_human_wait() {
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let sentence =
            "要在「Desk Mac」上查看和操作桌面应用，请先在系统设置中开启可访问性权限。".to_owned();
        let card = computer_permission_card(
            sentence.clone(),
            bot,
            computer,
            chat,
            PathStyle::Posix,
            Dispatched {
                script: None,
                mcp: None,
                computer: Some(computer),
                effective_arguments: None,
                approved_http_origin: None,
            },
        );
        assert_eq!(card.reason, ApprovalReason::ComputerPermission);
        assert_eq!(card.bot, bot);
        assert_eq!(card.computer, computer);
        assert_eq!(card.chat, chat);
        assert!(
            !card.auto_review,
            "Auto review never judges a system-permission card"
        );
        assert!(!card.review_only);
        assert!(card.rule.is_none());
        assert!(card.lasting_scope.is_none());
        assert!(card.lasting_scope_display.is_none());
        assert!(card.cwd.is_none());
        assert_eq!(card.dispatched.computer, Some(computer));
        assert_eq!(
            card.app_context,
            Some(AppApprovalContext::Permission {
                sentence: sentence.clone()
            })
        );
        // The card summary is the complete sentence, never a tool prefix or
        // the Run's working directory.
        let summary = neha_record::approval_text::approval_summary_with(
            "app_observe",
            &json!({"screenshot": true}),
            Some("/home/ada/private"),
            PathStyle::Posix,
            card.app_context.as_ref(),
        );
        assert_eq!(summary, sentence);
        assert!(!summary.contains("app_observe"), "{summary}");
        assert!(!summary.contains("/home/ada"), "{summary}");
    }

    #[test]
    fn a_resumed_permission_answer_only_matches_the_computer_the_user_answered() {
        let answered = Id::new();
        let current_home = Id::new();
        assert!(permission_target_matches(None, answered, answered));
        assert!(permission_target_matches(
            Some(answered),
            current_home,
            answered
        ));
        // A stale Home captured before the replan awaited must not let a Home
        // move dispatch under the old card's answer.
        assert!(!permission_target_matches(None, current_home, answered));
        assert!(!permission_target_matches(
            Some(current_home),
            answered,
            answered
        ));
    }
}
