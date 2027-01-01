//! How Approval requests, answers, and lasting Rules project authority.
//!
//! An Approval belongs to one Run and the User it acts for. Its answer can
//! resume that Run, grant one folder for the next action, or record a Rule
//! for later Runs. The projection keeps the card's original audience and
//! the Run state the record describes, including Group authority.

use neha::record::{
    ApprovalDecided, ApprovalExpired, ApprovalReason, ApprovalRequested, Author, AutomationTrigger,
    Event, RuleAdded, RuleRemoved, RunOrigin,
};

use super::waits::{self, WaitTransition};
use super::*;

/// How much quiet trust one Local Computer action carries.
///
/// The tier is the one authority for the low-friction Local shortcuts and the
/// SSH Allow rule. It never replaces [`State::attended_for_management`], which
/// still guards application control and Space management writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalTrustTier {
    /// The owner's own watched work in a solo container: a 1:1 Chat, a solo
    /// Board Task, a Subagent / `SubagentDelivery` derived from one, or a clean
    /// space-owned `ProcessEvent` wake derived from one.
    OwnerWatched,
    /// The owner's own scheduled Automation (a Schedule, never a Watcher or
    /// quiet check) and the Subagents or clean `ProcessEvent` wakes it derives,
    /// without external taint.
    OwnerSchedule,
    /// A Run nobody watches in the owner's solo container: another User, a
    /// Watcher, an externally tainted or legacy process wake, or an
    /// external-tainted schedule.
    UnattendedExternal,
    /// A shared container or another User's Run on the owner's machine.
    Shared,
}

/// Returns whether `run` derives from the owner's own clean Schedule
/// Automation.
///
/// A clean owner Schedule is a Schedule trigger (never a Watcher, quiet
/// check, or Webhook), for the same Bot and Conversation, created and
/// prompted by the acting User. The Local trust tier and startup restart
/// recovery share this one rule.
#[must_use]
pub fn clean_owner_schedule(state: &State, run: &RunView) -> bool {
    let work_id = run.origin_automation.or_else(|| {
        (run.origin == RunOrigin::Automation)
            .then_some(run.automation)
            .flatten()
    });
    work_id
        .and_then(|id| state.automation.get(&id))
        .is_some_and(|work| {
            matches!(work.trigger, AutomationTrigger::Schedule(_))
                && !run.quiet
                && !crate::state::taint::watcher_trigger(run)
                && work.bot == run.bot
                && work.conversation == run.chat
                && work.creator == run.acting
                && work.prompt_author == Some(run.acting)
        })
}

/// Returns the Local Computers one Approval's action touches, as
/// `(computer, owner)` pairs: its target and, for a `transfer_file` card, the
/// resolved source. Another User's Local machine always needs its owner's
/// answer, including as the source of a copy whose destination is Hosted.
fn local_approval_computers<S: StateAccess>(state: &S, view: &ApprovalView) -> Vec<(Id, Id)> {
    let mut ids = vec![view.computer];
    if view.tool == "transfer_file"
        && let Some(source) = view.transfer_from
        && source != view.computer
    {
        ids.push(source);
    }
    ids.into_iter()
        .filter_map(|id| {
            state
                .computer(&id)
                .filter(|computer| computer.kind == "local")
                .map(|computer| (id, computer.owner))
        })
        .collect()
}

/// Returns the application one Approval names, from its card or its lasting
/// application scope, and whether its answer also allows local first use.
fn app_approval_target(view: &ApprovalView) -> (Option<String>, bool) {
    let scope = match &view.lasting_scope {
        Some(neha::record::ApprovalScope::AppGrant {
            app_id,
            also_allow_local,
            ..
        }) => Some((app_id.clone(), *also_allow_local)),
        _ => None,
    };
    let app_id = view
        .app
        .as_ref()
        .map(|app| app.app_id.clone())
        .or_else(|| scope.as_ref().map(|(app_id, _)| app_id.clone()));
    let also_allow_local = view.app.as_ref().is_some_and(|app| app.also_allow_local)
        || scope.is_some_and(|(_, also_allow_local)| also_allow_local);
    (app_id, also_allow_local)
}

/// Derives why a `Review` card asked for confirmation from its Run's origin
/// and resolved external taint.
pub fn review_context_for_run_with_taint(
    origin: RunOrigin,
    external: bool,
) -> Option<ApprovalReviewContext> {
    match origin {
        RunOrigin::ProcessEvent => Some(if external {
            ApprovalReviewContext::ProcessWakeExternal
        } else {
            ApprovalReviewContext::ProcessWake
        }),
        RunOrigin::Automation => Some(if external {
            ApprovalReviewContext::AutomationExternal
        } else {
            ApprovalReviewContext::Automation
        }),
        RunOrigin::Subagent | RunOrigin::SubagentDelivery => Some(ApprovalReviewContext::Subagent),
        RunOrigin::User | RunOrigin::BoardTask => {
            external.then_some(ApprovalReviewContext::ExternalContent)
        }
    }
}

/// Whether an Approval card carries a `review_context` projection.
///
/// Every `Review` card does. A `Rule` card with no rule is a deterministic
/// gate that names no user rule (an owner Schedule, a Watcher, a Skill, or a
/// machine policy); an unattended origin still carries its review context so
/// the card can say what triggered it instead of claiming a user rule asked.
pub(super) fn approval_projects_review_context(
    reason: ApprovalReason,
    rule: Option<Id>,
    origin: RunOrigin,
) -> bool {
    reason == ApprovalReason::Review
        || (reason == ApprovalReason::Rule
            && rule.is_none()
            && matches!(
                origin,
                RunOrigin::Automation
                    | RunOrigin::ProcessEvent
                    | RunOrigin::Subagent
                    | RunOrigin::SubagentDelivery
            ))
}

/// Checks whether a Run already shows external taint during replay, including
/// mid-run external reads recorded in `run.actions`.
fn run_has_mid_run_external_taint<S: StateAccess>(state: &S, run: &RunView) -> bool {
    if run.external_taint == Some(true) || crate::state::taint::watcher_trigger(run) {
        return true;
    }
    let home = run
        .computer
        .or_else(|| state.bot(&run.bot).map(|bot| bot.computer));
    run.actions
        .iter()
        .filter(|action| action.finished)
        .any(|action| {
            crate::state::taint::external_read_taints_in(
                state,
                &action.tool,
                action.server,
                action.computer,
                home,
            ) || (action.status == neha::record::ActionStatus::Succeeded
                && crate::state::taint::reads_library_page(&action.tool, &action.arguments))
        })
}

/// Records an Approval card and parks the Run on it.
pub(super) fn apply_requested<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: Box<ApprovalRequested>,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    // A server-served call names its server in the Computer field, because no
    // Computer runs it; every other card names the one the action runs on.
    if let Some(server) = data.server
        && state.mcp(&server).is_none()
        // A Computer MCP card names its Computer's synthetic server id; it has
        // no Space MCP record and is checked against the Computer at dispatch.
        && !neha::computer::is_computer_mcp_server(server)
    {
        return Err("an approval must name a connected server".to_owned());
    }
    let run = required_run(
        state,
        cold,
        data.run,
        "an approval must belong to a started run",
    )?;
    if !waits::can_enter_request_status(run.status) {
        return Err("an approval must belong to a working run".to_owned());
    }
    // A card names the Run's Home Computer, or one the Bot's owner granted it.
    // A server-served call names the server in the Computer field.
    let target = data.server.is_some()
        || run.computer == Some(data.computer)
        || (state
            .bot(&run.bot)
            .is_some_and(|bot| bot.owner == run.acting)
            && state.contains_computer_grant(&(data.computer, run.bot))
            && state
                .computer(&data.computer)
                .is_some_and(|computer| computer.owner == run.acting));
    if data.bot != run.bot || data.chat != run.chat || data.acting != run.acting || !target {
        return Err("an approval must name its run's Bot, Chat, Computer, and User".to_owned());
    }
    if data.ambiguous && data.reason != ApprovalReason::Rule {
        return Err("only a rule ask can be ambiguous".to_owned());
    }
    if data.ambiguous && data.rule.is_some() {
        return Err("an ambiguous approval names no rule".to_owned());
    }
    if cold.approvals().any(|view| view.approval == data.approval) {
        return Err("an approval is recorded once".to_owned());
    }
    let review_context = approval_projects_review_context(data.reason, data.rule, run.origin)
        .then(|| {
            let external = run_has_mid_run_external_taint(state, &run);
            review_context_for_run_with_taint(run.origin, external)
        })
        .flatten();
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "an approval must belong to a started run",
    )?;
    waits::transition(run, WaitTransition::EnterApproval(data.approval))?;
    let subagent_title = run.subagent_title.clone();
    cold.push_approval(ApprovalView {
        approval: data.approval,
        run: data.run,
        bot: data.bot,
        computer: data.computer,
        transfer_from: data.transfer_from,
        app: data.app,
        chat: data.chat,
        thread: None,
        subagent_title,
        acting: data.acting,
        action: data.action,
        index: data.index,
        step: data.step,
        call: data.call,
        tool: data.tool,
        arguments: data.arguments,
        summary: data.summary,
        reason: data.reason,
        ambiguous: data.ambiguous,
        rule: data.rule,
        lasting_scope: data.lasting_scope,
        lasting_scope_display: data.lasting_scope_display,
        server: data.server,
        skill: data.skill,
        script: data.script,
        script_sha256: data.script_sha256,
        grant_folder: data.grant_folder,
        read_grant_folder: data.read_grant_folder,
        // The card shows the directory the action itself lands in, as the
        // card recorded it: on an SSH target that is the target's own
        // directory, which is not the Run's. A record written before runs
        // named a directory has none to project.
        cwd: data.cwd,
        path_style: data.path_style,
        ssh_settings: data.ssh_settings,
        transfer_from_settings: data.transfer_from_settings,
        ssh_host_key_fingerprint: data.ssh_host_key_fingerprint,
        mcp_url_plan: data.mcp_url_plan,
        cautions: data.cautions,
        decided: None,
        expires_at: data.expires_at,
        review_reason: data.review_reason,
        review_context,
        review_unavailable: data.review_unavailable,
        review_failed: data.review_failed,
        http_fill_origin: data.http_fill_origin,
        outgoing_draft: data.outgoing_draft,
        decided_outgoing_draft: None,
        expired: false,
        handoff: data.handoff,
        seq: event.seq,
    });
    // The card records the calls its step skipped before it, so the allowed
    // resume reads them at their positions.
    if !data.skipped.is_empty() {
        state.insert_wait_skip(data.run, data.skipped.clone());
    }
    // The card parks the reply its action belongs to, so the allowed resume
    // rechecks the screen against the observation the Model decided from.
    state.insert_run_decision(data.run, data.decision);
    state.follow_run(data.run)?;
    Ok(())
}

/// Expires one unattended Approval without running its action.
pub(super) fn apply_expired<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: ApprovalExpired,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let approval = optional(cold.approval(&data.approval))?
        .ok_or("an expired approval must have been requested")?
        .clone();
    if approval.decided.is_some() || approval.expired {
        return Err("an approval expires only while it is undecided".to_owned());
    }
    if approval.run != data.run {
        return Err("an expired approval must name its run".to_owned());
    }
    if !matches!(event.author, Author::Bot(bot) if bot == approval.bot)
        || event.acting != Some(approval.acting)
    {
        return Err("an approval expires as its run's Bot".to_owned());
    }
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "an expired approval must belong to a started run",
    )?;
    waits::transition(run, WaitTransition::ExpireApproval(data.approval))?;
    required(
        cold.approval_mut(&data.approval),
        "an expired approval must have been requested",
    )?
    .expired = true;
    super::board::reclaim_expiry_blocked_task(cold, data.run);
    // The action never ran. Its resumed step reads this exact tool result and
    // records the call as skipped, so no replay can execute it later.
    let skip = neha::record::SkippedCall {
        call: approval.call.clone(),
        text: EXPIRED_TOOL_RESULT.to_owned(),
        index: Some(approval.index),
    };
    state.wait_skip_entry(data.run).push(skip);
    state.follow_run(data.run)?;
    Ok(())
}

/// Applies the acting User's answer to one Approval.
pub(super) fn apply_decided<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: ApprovalDecided,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let approval = optional(cold.approval(&data.approval))?
        .ok_or("a decided approval must have been requested")?;
    if approval.decided.is_some() || approval.expired {
        return Err("an approval is decided once".to_owned());
    }
    if approval.run != data.run {
        return Err("a decided approval must name its run".to_owned());
    }
    let chat = approval.chat;
    let local_ends = local_approval_computers(state, approval);
    let answered = if approval.reason == ApprovalReason::SpaceManagement {
        state.may_answer_space_management(approval.bot, approval.acting, data.user)
    } else if state.is_threaded_container(chat) {
        state
            .container_role(chat, data.user)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
    } else {
        approval.acting == data.user
    };
    if !answered
        || local_ends.iter().any(|(_, owner)| *owner != data.user)
        || event.acting != Some(data.user)
        || !matches!(event.author, Author::User(author) if author == data.user)
    {
        return Err("an approval is answered by its acting User".to_owned());
    }

    // The card records whether its action could last when it was written. An
    // older policy offered a tool-wide answer for writes today's policy asks
    // one at a time, and replay keeps the answer the record holds; the answer
    // command checks today's policy before it writes a lasting decision.
    if approval.reason == ApprovalReason::SpaceManagement
        && data.lasting
        && approval.lasting_scope.is_none()
    {
        return Err("a one-shot Space management approval cannot last".to_owned());
    }
    let (
        allow,
        reason,
        bot,
        acting,
        computer,
        scope,
        read_scope,
        chat,
        call,
        index,
        tool,
        server,
        arguments,
    ) = {
        let approval = required(
            cold.approval_mut(&data.approval),
            "a decided approval must have been requested",
        )?;
        approval.decided = Some(data.allow);
        approval.decided_outgoing_draft = data.outgoing_draft.clone();
        (
            data.allow,
            approval.reason,
            approval.bot,
            approval.acting,
            approval.computer,
            approval.grant_folder.clone(),
            approval.read_grant_folder.clone(),
            approval.chat,
            approval.call.clone(),
            approval.index,
            approval.tool.clone(),
            approval.server,
            approval.arguments.clone(),
        )
    };
    // A solo-owner Chat or Group/Board carries the same trust as a private
    // Chat; a shared container never mints one. The predicate reads the
    // projection live and names the answerer, so a roster change while the
    // card waited tightens it. The consent sets below still name the Run's
    // acting User: an answer covers that User's Bots, never the answerer's.
    let group = state.is_threaded_container(chat);
    let solo = crate::state::StateAccess::is_solo_owner_container(state, chat, data.user);
    // The owner's own Schedule run may answer a legacy first-use card (from a
    // record written before Schedule runs got their narrowed Rule card)
    // without a lasting whole-machine offer; its one answer still retires the
    // Bot's first-use question so the question does not repeat.
    let owner_schedule = {
        let run = run_at(state, cold, data.run)?;
        run.is_some_and(|run| {
            run.origin == RunOrigin::Automation
                && run.external_taint != Some(true)
                && run
                    .origin_automation
                    .or(run.automation)
                    .and_then(|id| state.automation_item(&id))
                    .is_some_and(|work| {
                        matches!(work.trigger, AutomationTrigger::Schedule(_))
                            && !run.quiet
                            && work.bot == run.bot
                            && work.conversation == run.chat
                            && work.creator == run.acting
                            && work.prompt_author == Some(run.acting)
                    })
        })
    };
    let run = run_mut_at(
        state,
        cold,
        data.run,
        "a decided approval must belong to a started run",
    )?;
    let quiet_watcher = run.quiet;
    let (app_id, also_allow_local) = cold
        .approvals()
        .find(|view| view.approval == data.approval)
        .map(app_approval_target)
        .unwrap_or((None, false));
    // Version 3 is the answer that retires a Bot's first-use consent from an
    // owner wake. Historical v1/v2 answers keep their one-Run scope, so a
    // rebuilt projection matches the one loaded from the hydrated consent
    // table.
    let solo_owner_wake = event.version >= 3
        && matches!(
            run.origin,
            RunOrigin::ProcessEvent | RunOrigin::SubagentDelivery
        )
        && local_ends.iter().any(|(_, owner)| *owner == acting);
    waits::transition(
        run,
        WaitTransition::DecideApproval {
            approval: data.approval,
            allow,
        },
    )?;
    // Consent sets are written only after the Run lookup succeeds, matching
    // the legacy reducer's observable partial-update order.
    if allow {
        if reason == ApprovalReason::FirstUseLocal {
            // The card's recorded range decides what the answer keeps. A card
            // that offered none — an unattended rule or review card, or a
            // legacy one written before the field existed — covers this Run
            // only, so a wake cannot mint trust for the next one. A solo
            // owner's first-use card records the Bot-level first use.
            //
            // A quiet Watcher check is the one unattended exception: its
            // first-use card is the Automation admission gate and fires
            // every interval, so the owner's one-time answer retires the
            // Bot's first-use question for later checks. The card still
            // offers no lasting whole-machine scope, and no answer can set
            // the machine's Allow policy from an unattended check.
            let offered = cold
                .approvals()
                .find(|view| view.approval == data.approval)
                .and_then(|view| view.lasting_scope.clone());
            let offered_computer = match &offered {
                Some(neha::record::ApprovalScope::LocalComputer { computer }) => Some(*computer),
                _ => None,
            };
            let consent_computer = offered_computer
                .or_else(|| {
                    local_ends
                        .iter()
                        .find(|(id, _)| *id == computer)
                        .or_else(|| (local_ends.len() == 1).then(|| &local_ends[0]))
                        .map(|(id, _)| *id)
                })
                .unwrap_or(computer);
            let consent_is_local = state
                .computer(&consent_computer)
                .is_some_and(|view| view.kind == "local");
            let consent_owner = state.computer(&consent_computer).map(|view| view.owner);
            // A solo owner's `ProcessEvent` or `SubagentDelivery` wake follows
            // the same Bot-level retirement rule since version 3: the card
            // keeps no whole-machine lasting scope on unattended/tainted wakes,
            // while allowing it still settles this Bot's first-use consent so
            // future wakes do not loop.
            if solo
                && (offered_computer.is_some()
                    || (consent_is_local
                        && (offered.is_some()
                            || (quiet_watcher
                                && local_ends.iter().any(|(_, owner)| *owner == acting))
                            || owner_schedule
                            || solo_owner_wake)))
            {
                state.insert_first_use_allowed((bot, acting, consent_computer));
            } else {
                state.insert_local_run(data.run);
            }
            if data.lasting && consent_owner == Some(data.user) {
                // The owner chose "all my Bots" on this machine. The approval
                // itself carries the decision, so no new event or rule is
                // written.
                state.insert_owner_computer_allowed((data.user, consent_computer));
                // The machine's execution policy is the other half of the same
                // answer: a reader of the projection must see what the machine
                // now lets its Bots do. An explicit later choice keeps its value,
                // so replaying an old approval never overrides a newer setting.
                if let Some(view) = state.computer_mut(&consent_computer)
                    && view.execution_policy.is_none()
                {
                    view.execution_policy = Some(neha::record::LocalExecutionPolicy::Allow);
                }
            }
        }
        if reason == ApprovalReason::FirstAppControl {
            // The card named the Computer it covered; the decision itself
            // carries no Computer field, so the projected card answers.
            let computer = cold
                .approvals()
                .find(|view| view.approval == data.approval)
                .map(|view| view.computer);
            if let Some(computer) = computer {
                state.insert_app_control_run((data.run, computer));
            }
        }
        if reason == ApprovalReason::FirstScreenUse {
            // The answer covers every later screen action of the run it was
            // given in, whether or not it also lasts. A lasting answer's
            // rules carry the consent for later runs.
            state.insert_screen_run(data.run);
        }
        if reason == ApprovalReason::AppAccess {
            // The answer admits this Run to the application it named; a
            // lasting answer's Computer grant covers later Runs.
            if let Some(app_id) = app_id.as_deref() {
                state.insert_run_app_access((data.run, computer, app_id.to_owned()));
            }
            // "Also let this Bot run on the machine": the owner's lasting
            // answer on their own solo Run settles the Bot's first use there
            // without writing a machine policy, and a one-time answer covers
            // this Run only.
            if also_allow_local {
                let owner = state.computer(&computer).map(|view| view.owner);
                if data.lasting && solo && owner == Some(acting) {
                    state.insert_first_use_allowed((bot, acting, computer));
                } else {
                    state.insert_local_run(data.run);
                }
            }
        }
        if reason == ApprovalReason::AppForeground {
            // The answer lets this Run bring the application to the
            // foreground once; a lasting answer's Computer grant covers later
            // Runs.
            if let Some(app_id) = app_id.as_deref() {
                state.insert_run_app_foreground((data.run, computer, app_id.to_owned()));
            }
        }
        if matches!(reason, ApprovalReason::Grant | ApprovalReason::ReadGrant) && !group {
            // The owner answered a grant or read card, which names the Bot,
            // the folder, and the machine: that also answers the first use of
            // this machine.
            state.insert_first_use_allowed((bot, acting, computer));
        }
    }
    if allow && reason == ApprovalReason::Grant {
        // The folder is allowed for the action this answer resumed, whether or
        // not the answer also lasts for later runs. A lasting answer updates
        // the Bot, which the run's pinned access deliberately ignores.
        if let Ok(run) = run_mut_at(
            state,
            cold,
            data.run,
            "a decided approval must belong to a started run",
        ) {
            run.once_grant = scope;
        }
    }
    if allow && reason == ApprovalReason::ReadGrant {
        // A one-time read reaches the resumed action as a read root, never as
        // a write root: the answer allowed a read.
        if let Ok(run) = run_mut_at(
            state,
            cold,
            data.run,
            "a decided approval must belong to a started run",
        ) {
            run.once_read_grant = read_scope;
        }
    }
    if !allow && run_at(state, cold, data.run)?.is_some_and(|run| run.status == RunStatus::Running)
    {
        // The action never runs. Its resumed step reads this exact tool result
        // and records the call as skipped, so the Model continues without it.
        let skip_text = if reason == ApprovalReason::AppForeground {
            FOREGROUND_DENIED_TOOL_RESULT
        } else {
            DENIED_TOOL_RESULT
        };
        state
            .wait_skip_entry(data.run)
            .push(neha::record::SkippedCall {
                call,
                text: skip_text.to_owned(),
                index: Some(index),
            });
        let denied_arguments =
            match neha::tool::identity_arguments_for_tool(&tool, server, &arguments) {
                std::borrow::Cow::Owned(cleaned) => cleaned,
                std::borrow::Cow::Borrowed(_) => arguments,
            };
        let denied = super::DeniedCallKey {
            tool,
            server,
            arguments: denied_arguments,
        };
        let calls = state.run_denied_call_entry(data.run);
        if !calls.contains(&denied) {
            calls.push(denied);
        }
    }
    state.follow_run(data.run)?;
    Ok(())
}

/// The result a denied action's call carries into the resumed step.
pub const DENIED_TOOL_RESULT: &str = "The user denied this action. Do not retry the exact same action; continue without it or \
     explain to the user.";

/// The result a denied foreground-switch (`AppForeground`) card carries into
/// the resumed step when the user chooses to handle it themselves.
pub const FOREGROUND_DENIED_TOOL_RESULT: &str = "The user chose to handle this themselves rather than bringing the application to the \
     foreground. Do not retry activate; wait for the user or continue in the background.";

/// The result an expired unattended Approval's call carries into the resumed step.
pub const EXPIRED_TOOL_RESULT: &str = "The approval request expired before the user answered \
     (unattended). Summarize the current status and what still needs their confirmation rather \
     than retrying the same gated action.";

/// Adds a lasting Rule made by its User.
pub(super) fn apply_rule_added<S>(
    state: &mut S,
    event: &Event,
    data: RuleAdded,
) -> Result<(), String>
where
    S: StateAccess,
{
    if state.bot(&data.bot).is_none() {
        return Err("a rule must belong to an existing Bot".to_owned());
    }
    if event.acting != Some(data.user)
        || !matches!(event.author, Author::User(author) if author == data.user)
    {
        return Err("a rule is made by its User".to_owned());
    }
    if state.rules().any(|rule| rule.rule == data.rule) {
        return Err("a rule is recorded once".to_owned());
    }
    state.push_rule(RuleView {
        rule: data.rule,
        bot: data.bot,
        user: data.user,
        effect: data.effect,
        tool: data.tool,
        command_prefix: data.command_prefix,
        path_prefix: data.path_prefix,
        server: data.server,
        skill: data.skill,
        script: data.script,
        screen: data.screen,
        app_computer: data.app_computer,
        computer: data.computer,
        seq: event.seq,
    });
    Ok(())
}

/// Removes a Rule as the User named by the record.
pub(super) fn apply_rule_removed<S>(
    state: &mut S,
    event: &Event,
    data: RuleRemoved,
) -> Result<(), String>
where
    S: StateAccess,
{
    if event.acting != Some(data.user)
        || !matches!(event.author, Author::User(author) if author == data.user)
    {
        return Err("a rule is removed by the User who removed it".to_owned());
    }
    let Some(rule) = state.rule(&data.rule) else {
        // A package cleanup and a User's rule removal can name the same rule
        // while both are deciding. The record is append-only, so replay must
        // treat the later removal as the idempotent no-op it is on the wire.
        return Ok(());
    };
    // `user` names the remover, not the maker: a Bot's owner may remove a
    // rule another User made.
    if rule.bot != data.bot {
        return Err("a removed rule must name its Bot".to_owned());
    }
    state.remove_rule(&data.rule);
    Ok(())
}

/// Why one account may not answer an Approval, when it may not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalRefusal {
    /// Refused: the Approval is in a Chat and the account is not its acting
    /// User.
    NotActing,
    /// Refused: the Approval targets a Local Computer and the account is not
    /// the machine's owner.
    NotComputerOwner,
    /// Refused: the Approval is in a Group and the account lacks `Post`.
    NotWriter,
    /// Refused: a Space management Approval belongs to the acting User or the
    /// Bot's owner.
    ManagementOnly,
    /// Refused: the account cannot reach the Conversation or its Bot.
    Unreachable,
}

/// The Group facts one Approval's answerability depends on.
///
/// [`State::approval_refusal`] builds these from Hot state, and the live and
/// catch-up Event projection builds them from its `Visibility`
/// snapshot, so both read the same rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupApprovalFacts {
    /// Whether the Approval is a Space management write.
    pub management: bool,
    /// The User the Run acts for.
    pub acting: Id,
    /// The Bot that asks.
    pub bot: Id,
    /// Whether the reader's Group role includes `Post`.
    pub member_post: bool,
    /// Whether the Bot still holds a Group grant.
    pub bot_in_group: bool,
    /// Whether the reader owns the Bot.
    pub owns_bot: bool,
    /// The owner of the Local Computer the Approval targets, when it targets
    /// one. Only that owner answers a Local Computer Approval.
    pub local_computer_owner: Option<Id>,
}

impl GroupApprovalFacts {
    /// Returns why one account may not answer the Group Approval, if it may not.
    pub fn refusal(self, account: Id) -> Option<ApprovalRefusal> {
        if self
            .local_computer_owner
            .is_some_and(|owner| owner != account)
        {
            return Some(ApprovalRefusal::NotComputerOwner);
        }
        if self.management {
            // A management Approval skips the Post rule; the acting User or the
            // Bot's owner answers it, and the Bot's grant is not the permission.
            return (account != self.acting && !self.owns_bot)
                .then_some(ApprovalRefusal::ManagementOnly);
        }
        if !self.member_post {
            return Some(ApprovalRefusal::NotWriter);
        }
        if !self.bot_in_group {
            return Some(ApprovalRefusal::Unreachable);
        }
        None
    }
}

impl State {
    /// Returns whether the Acting User still has authority to answer a Space
    /// management Approval.
    ///
    /// Management cards skip the Post rule, but the Acting User must still be
    /// a Space User who can read the Conversation; once they leave, the Bot's
    /// owner takes over as the direct responder.
    fn management_acting_authorized(&self, view: &ApprovalView) -> bool {
        self.users.contains_key(&view.acting) && self.reads_conversation(view.chat, view.acting)
    }

    /// Returns the User an Approval authoritatively waits for.
    ///
    /// A Local Computer Approval waits for the machine's owner. A Space
    /// management Approval waits for its Acting User while they retain
    /// authority, otherwise for the Bot's owner. Every other Approval waits
    /// for its Acting User, even when other Group writers may also answer.
    #[must_use]
    pub fn approval_waiting_on(&self, view: &ApprovalView) -> Id {
        let local_ends = local_approval_computers(self, view);
        if let Some((_, owner)) = local_ends.first() {
            return *owner;
        }
        if view.reason == ApprovalReason::SpaceManagement {
            if self.management_acting_authorized(view) {
                return view.acting;
            }
            if let Some(owner) = self.bot(&view.bot).map(|bot| bot.owner) {
                return owner;
            }
        }
        view.acting
    }

    /// Returns whether `account` is the direct (L1) responder for an Approval.
    ///
    /// Only a direct responder may be named by the global attention list and
    /// push notifications. The check shares [`State::approval_refusal`] with
    /// the answering command so a viewer who cannot answer is never direct.
    #[must_use]
    pub fn approval_direct(&self, view: &ApprovalView, account: Id) -> bool {
        if view.decided.is_some()
            || view.expired
            || !self.users.contains_key(&account)
            || self.approval_refusal(view, account).is_some()
        {
            return false;
        }
        let local_ends = local_approval_computers(self, view);
        if !local_ends.is_empty() {
            return local_ends.iter().all(|(_, owner)| *owner == account);
        }
        if view.reason == ApprovalReason::SpaceManagement {
            if !self.is_threaded_container(view.chat) {
                return account == view.acting;
            }
            let owner = self.bot(&view.bot).map(|bot| bot.owner);
            return (account == view.acting && self.management_acting_authorized(view))
                || owner == Some(account);
        }
        if self.is_threaded_container(view.chat) {
            let acting_can = self.users.contains_key(&view.acting)
                && self.approval_refusal(view, view.acting).is_none();
            return account == view.acting || !acting_can;
        }
        account == view.acting
    }

    /// Returns every User who is a direct (L1) responder for one pending
    /// Approval, using the same authority as [`Self::approval_direct`].
    ///
    /// `local_owners` names the owners of the Local Computers the action
    /// touches. The caller derives it from the event's Computer and source.
    #[must_use]
    pub fn approval_direct_recipients(
        &self,
        chat: Id,
        bot: Id,
        acting: Id,
        management: bool,
        local_owners: &[Id],
    ) -> Vec<Id> {
        let threaded = self.is_threaded_container(chat);
        let bot_owner = self.bot(&bot).map(|view| view.owner);
        let local_owner = local_owners.first().copied();
        let can_answer = |user: Id| -> bool {
            if !self.users.contains_key(&user) {
                return false;
            }
            if local_owners.iter().any(|owner| *owner != user) {
                return false;
            }
            if !self.reads_conversation(chat, user) {
                return false;
            }
            if threaded {
                GroupApprovalFacts {
                    management,
                    acting,
                    bot,
                    member_post: self
                        .container_role(chat, user)
                        .is_some_and(|role| role.includes(GroupRole::Post))
                        && !self.container_archived(chat),
                    bot_in_group: self.bot_container_role(chat, bot).is_some(),
                    owns_bot: bot_owner == Some(user),
                    local_computer_owner: local_owner,
                }
                .refusal(user)
                .is_none()
            } else if user != acting {
                false
            } else if management {
                self.may_answer_space_management(bot, acting, user)
            } else {
                self.can_act_in_conversation(chat, bot, user)
            }
        };
        let acting_can = can_answer(acting);
        let acting_authorized =
            management && self.users.contains_key(&acting) && self.reads_conversation(chat, acting);
        let direct = |user: Id| -> bool {
            if !can_answer(user) {
                return false;
            }
            if !local_owners.is_empty() {
                return local_owners.iter().all(|owner| *owner == user);
            }
            if management {
                if !threaded {
                    return user == acting;
                }
                return (user == acting && acting_authorized) || bot_owner == Some(user);
            }
            if threaded {
                user == acting || !acting_can
            } else {
                user == acting
            }
        };
        let mut recipients: Vec<Id> = if threaded {
            self.users
                .keys()
                .copied()
                .filter(|user| direct(*user))
                .collect()
        } else {
            [acting].into_iter().filter(|user| direct(*user)).collect()
        };
        recipients.sort_unstable();
        recipients
    }

    /// Returns whether a Bot's first Local use for a User on one Computer was
    /// allowed.
    ///
    /// The machine owner's "all my Bots" answer covers every Bot of theirs on
    /// that Computer beside the answer that named one Bot.
    #[must_use]
    pub fn first_use_allowed(&self, bot: Id, acting: Id, computer: Id) -> bool {
        self.first_use_allowed.contains(&(bot, acting, computer))
            || self.owner_computer_allowed.contains(&(acting, computer))
    }

    /// Returns whether one Run's User already allowed a Local first use in it.
    #[must_use]
    pub fn local_run_allowed(&self, run: Id) -> bool {
        self.local_runs.contains(&run)
    }

    /// Returns whether a Run's User already denied this exact call.
    ///
    /// A denied call never asks again: a Model that repeats it is refused, so
    /// a denial cannot become a retry loop of cards.
    #[must_use]
    pub fn was_denied_in_run(
        &self,
        run: Id,
        tool: &str,
        server: Option<Id>,
        arguments: &serde_json::Value,
    ) -> bool {
        let arguments = neha::tool::identity_arguments_for_tool(tool, server, arguments);
        self.run_denied_calls.get(&run).is_some_and(|calls| {
            calls.iter().any(|call| {
                call.tool == tool
                    && call.server == server
                    && neha::tool::identity_arguments_for_tool(tool, call.server, &call.arguments)
                        .as_ref()
                        == arguments.as_ref()
            })
        })
    }

    /// Returns why one account may not answer an Approval, when it may not.
    ///
    /// This is the one authoritative answerability rule: `approval_decide`
    /// maps a refusal to the error it has always reported, `approval_list`
    /// filters its Chat cards with it, and `attention_list` offers only the
    /// approvals it admits. A Chat Approval belongs to its acting User; a
    /// Group Approval to a `Post` member, except a Space management Approval,
    /// which only the acting User or the Bot's owner answers. Every answer
    /// also needs the account's current access to the Conversation and its
    /// Bot, so an access or membership change closes a card the record still
    /// lists.
    pub fn approval_refusal(&self, view: &ApprovalView, account: Id) -> Option<ApprovalRefusal> {
        let management = view.reason == ApprovalReason::SpaceManagement;
        let local_ends = local_approval_computers(self, view);
        let local_computer_owner = local_ends.first().map(|(_, owner)| *owner);
        let local_owner_mismatch = local_ends.iter().any(|(_, owner)| *owner != account);
        // The same Post and Bot Grants protect both kinds of Thread.
        if self.is_threaded_container(view.chat) {
            if local_owner_mismatch {
                return Some(ApprovalRefusal::NotComputerOwner);
            }
            return GroupApprovalFacts {
                management,
                acting: view.acting,
                bot: view.bot,
                member_post: self
                    .container_role(view.chat, account)
                    .is_some_and(|role| role.includes(GroupRole::Post))
                    && !self.container_archived(view.chat),
                bot_in_group: self.bot_container_role(view.chat, view.bot).is_some(),
                owns_bot: self.bot(&view.bot).is_some_and(|bot| bot.owner == account),
                local_computer_owner,
            }
            .refusal(account);
        }
        if view.acting != account {
            return Some(ApprovalRefusal::NotActing);
        }
        if local_owner_mismatch {
            return Some(ApprovalRefusal::NotComputerOwner);
        }
        if management {
            if !self.may_answer_space_management(view.bot, view.acting, account) {
                return Some(ApprovalRefusal::Unreachable);
            }
        } else if !self.can_act_in_conversation(view.chat, view.bot, account) {
            return Some(ApprovalRefusal::Unreachable);
        }
        None
    }

    /// Returns whether a Local Computer's owner can answer a card for one
    /// conversation and Run. A private Chat only admits its acting User, so a
    /// card for another User's Run there cannot be answered; a shared
    /// Group/Board admits its Post members while the Bot still belongs to it.
    pub fn local_computer_owner_can_answer(
        &self,
        chat: Id,
        acting: Id,
        bot: Id,
        owner: Id,
    ) -> bool {
        if !self.is_threaded_container(chat) {
            return acting == owner;
        }
        GroupApprovalFacts {
            management: false,
            acting,
            bot,
            member_post: self
                .container_role(chat, owner)
                .is_some_and(|role| role.includes(GroupRole::Post))
                && !self.container_archived(chat),
            bot_in_group: self.bot_container_role(chat, bot).is_some(),
            owns_bot: self.bot(&bot).is_some_and(|view| view.owner == owner),
            local_computer_owner: Some(owner),
        }
        .refusal(owner)
        .is_none()
    }

    /// Returns whether a run's User already allowed a screen action in it.
    #[must_use]
    pub fn screen_run_allowed(&self, run: Id) -> bool {
        self.screen_runs.contains(&run)
    }

    /// Returns whether a Run's User already allowed this application on this
    /// Local Computer.
    #[must_use]
    pub fn app_run_allowed(&self, run: Id, computer: Id, app_id: &str) -> bool {
        self.run_app_access
            .iter()
            .any(|(allowed_run, allowed_computer, allowed_app)| {
                *allowed_run == run && *allowed_computer == computer && allowed_app == app_id
            })
    }

    /// Returns whether a Run's User already allowed this application to come
    /// to the foreground on this Local Computer.
    #[must_use]
    pub fn app_foreground_run_allowed(&self, run: Id, computer: Id, app_id: &str) -> bool {
        self.run_app_foreground
            .iter()
            .any(|(allowed_run, allowed_computer, allowed_app)| {
                *allowed_run == run && *allowed_computer == computer && allowed_app == app_id
            })
    }

    /// Returns whether one Approval card's owner-local fields are hidden from
    /// `account`.
    fn hides_approval_path(&self, view: &ApprovalView, account: Id) -> bool {
        let computer = match self.computer(&view.computer) {
            Some(computer) if computer.kind == "local" => Some(Some(computer.owner)),
            Some(_) => Some(None),
            None => None,
        };
        crate::approval_text::hides_card_path(
            computer,
            self.bot(&view.bot).is_some_and(|bot| bot.owner == account),
            account,
        )
    }

    /// Returns one recorded Approval as `account` may read its full card.
    ///
    /// Another User's Local Computer directory belongs to its owner: the same
    /// visibility rule as [`Self::approval_audience`] clears `cwd` and
    /// recomputes `summary` without the directory. Every full-card output uses
    /// this projection, so no command path leaks a hidden path.
    pub fn approval_for_viewer(&self, view: &ApprovalView, account: Id) -> ApprovalView {
        let mut visible = view.clone();
        if let Some(run) = self.runs.get(&view.run)
            && approval_projects_review_context(visible.reason, visible.rule, run.origin)
        {
            let external = run.external_taint == Some(true)
                || crate::state::taint::run_external_tainted_hot(self, view.run);
            visible.review_context =
                review_context_for_run_with_taint(run.origin, external).or(visible.review_context);
        }
        if self.hides_approval_path(view, account) {
            visible.cwd = None;
            visible.summary = crate::approval_text::hidden_approval_summary(
                &view.tool,
                &view.arguments,
                view.path_style.unwrap_or_default(),
            );
            // A lasting scope or legacy folder grant can name the same Local
            // directory the summary and cwd just dropped. None of them belong
            // to a viewer who may not see that machine's folder.
            visible.lasting_scope = None;
            visible.lasting_scope_display = None;
            visible.grant_folder = None;
            visible.read_grant_folder = None;
        }
        visible
    }

    /// Returns whether a Run has its Acting User present for a management
    /// write: a Run their Message started, not one the Board scheduled later.
    #[must_use]
    pub fn attended_for_management(&self, run: &RunView) -> bool {
        self.attended(run) && run.origin != neha::record::RunOrigin::BoardTask
    }

    /// Returns whether a run's source Message was written by a User.
    ///
    /// Delegates to `waits::run_is_attended`; request expiry uses
    /// `waits::WaitExpiryPolicy::for_run`, which also exempts Board Tasks.
    #[must_use]
    pub fn attended(&self, run: &RunView) -> bool {
        waits::run_is_attended(self, run)
    }

    /// Returns the Local trust tier one Run carries on its Home Computer.
    ///
    /// The answer is recomputed from the projection on every call, never
    /// cached, so a roster change tightens or widens it immediately. A Run on
    /// another User's machine or in a shared container is
    /// [`LocalTrustTier::Shared`]; the owner's own solo work is watched or
    /// scheduled only when its origin and captured derivation prove it.
    /// `attended` for a User Run reads the derived attended set, so a Bot
    /// handoff never receives the owner's trust.
    #[must_use]
    pub fn local_trust_tier(&self, run: &RunView) -> LocalTrustTier {
        let Some(bot) = self.bots.get(&run.bot) else {
            return LocalTrustTier::UnattendedExternal;
        };
        let home = run.computer.unwrap_or(bot.computer);
        let owned = self
            .computers
            .get(&home)
            // A Hosted Computer is Space-managed: a Member's Bot on a shared
            // Hosted Home still reaches its own Granted Local Computer, whose
            // owner check lives at the approval boundary.
            .is_some_and(|computer| computer.kind == "hosted" || computer.owner == run.acting);
        if !owned || !self.is_solo_owner_container(run.chat, run.acting) {
            return LocalTrustTier::Shared;
        }
        match run.origin {
            RunOrigin::User if self.attended(run) => LocalTrustTier::OwnerWatched,
            RunOrigin::BoardTask => LocalTrustTier::OwnerWatched,
            RunOrigin::Subagent | RunOrigin::SubagentDelivery if run.origin_attended => {
                LocalTrustTier::OwnerWatched
            }
            RunOrigin::ProcessEvent if run.origin_attended => LocalTrustTier::OwnerWatched,
            RunOrigin::Automation
            | RunOrigin::Subagent
            | RunOrigin::SubagentDelivery
            | RunOrigin::ProcessEvent => {
                if run.origin == RunOrigin::ProcessEvent && run.external_taint != Some(false) {
                    return LocalTrustTier::UnattendedExternal;
                }
                if run.external_taint == Some(true) {
                    return LocalTrustTier::UnattendedExternal;
                }
                if clean_owner_schedule(self, run) {
                    LocalTrustTier::OwnerSchedule
                } else {
                    LocalTrustTier::UnattendedExternal
                }
            }
            RunOrigin::User => LocalTrustTier::UnattendedExternal,
        }
    }

    /// Returns the bounded projection of one Approval whose Run still waits.
    ///
    /// `can_answer` is decided by [`State::approval_refusal`], the one rule the
    /// answering command, `approval_list`, and `attention_list` share. A
    /// reader who cannot act in the Conversation or whose access to the Bot
    /// changed reads the card without an answer.
    #[must_use]
    pub fn approval_audience(
        &self,
        view: &ApprovalView,
        account: Id,
    ) -> Option<ApprovalAudienceView> {
        let run = self.runs.get(&view.run)?;
        if run.status != RunStatus::Waiting || run.approval != Some(view.approval) {
            return None;
        }
        // Another User's Local Computer directory belongs to its owner:
        // a card reader who is not that owner sees no host path. When the
        // recorded Computer is unknown (for example a deleted Local Computer)
        // fail closed for everyone but the Bot's owner, like RunContext. The
        // stored summary is recomputed without the hidden directory too.
        let visible = self.approval_for_viewer(view, account);
        let can_answer = self.approval_refusal(view, account).is_none()
            && view.decided.is_none()
            && !view.expired;
        let owner_only = !local_approval_computers(self, view).is_empty();
        let can_last = can_answer
            && self
                .computers
                .get(&view.computer)
                .is_some_and(|computer| computer.owner == account)
            && matches!(
                view.lasting_scope,
                Some(neha::record::ApprovalScope::AppGrant { .. })
            );
        Some(ApprovalAudienceView {
            approval: view.approval,
            conversation: view.chat,
            thread: Some(self.run_thread_id(run).unwrap_or(run.message)),
            bot: view.bot,
            computer: view.computer,
            app: visible.app.clone(),
            subagent_title: view.subagent_title.clone(),
            action: view.action,
            tool: view.tool.clone(),
            server: view.server,
            arguments: Some(view.arguments.clone()),
            summary: visible.summary,
            reason: view.reason,
            ambiguous: Some(view.ambiguous),
            review_reason: view.review_reason.clone(),
            review_context: visible.review_context,
            review_unavailable: view.review_unavailable,
            review_failed: view.review_failed,
            http_fill_origin: view.http_fill_origin.clone(),
            outgoing_draft: view.outgoing_draft.clone(),
            decided_outgoing_draft: view.decided_outgoing_draft.clone(),
            cautions: view.cautions.clone(),
            lasting_scope: visible.lasting_scope,
            cwd: visible.cwd,
            waiting_on: self.approval_waiting_on(view),
            decided: view.decided,
            expires_at: view.expires_at,
            expired: view.expired,
            can_answer,
            can_last,
            direct: can_answer && self.approval_direct(view, account),
            owner_only,
        })
    }

    /// Returns the rules of one Bot.
    #[must_use]
    pub fn rules_of(&self, bot: Id) -> Vec<&RuleView> {
        self.rules.iter().filter(|rule| rule.bot == bot).collect()
    }
}
