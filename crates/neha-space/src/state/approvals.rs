//! How Approval requests, answers, and lasting Rules project authority.
//!
//! An Approval belongs to one Run and the User it acts for. Its answer can
//! resume that Run, grant one folder for the next action, or record a Rule
//! for later Runs. The projection keeps the card's original audience and
//! the Run state the record describes, including Group authority.

use neha::record::{
    ApprovalDecided, ApprovalExpired, ApprovalReason, ApprovalRequested, ApprovalRuleAdded,
    ApprovalRuleRemoved, Author, Event,
};

use super::access::Lookup;
use super::*;

/// Records an Approval card and parks the Run on it.
pub(super) fn apply_requested<S>(
    state: &mut S,
    event: &Event,
    data: Box<ApprovalRequested>,
) -> Result<(), String>
where
    S: StateAccess,
{
    // A server-served call names its server in the Computer field, because no
    // Computer runs it; every other card names the one the action runs on.
    if let Some(server) = data.server
        && state.mcp(&server).is_none()
    {
        return Err("an approval must name a connected server".to_owned());
    }
    let run = required(
        state.run(&data.run),
        "an approval must belong to a started run",
    )?;
    if !matches!(run.status, RunStatus::Queued | RunStatus::Running) {
        return Err("an approval must belong to a working run".to_owned());
    }
    let target = data.server.is_some() || run.computer == Some(data.computer);
    if data.bot != run.bot || data.chat != run.chat || data.acting != run.acting || !target {
        return Err("an approval must name its run's Bot, Chat, Computer, and User".to_owned());
    }
    if data.ambiguous && data.reason != ApprovalReason::ApprovalRule {
        return Err("only a rule ask can be ambiguous".to_owned());
    }
    if data.ambiguous && data.approval_rule.is_some() {
        return Err("an ambiguous approval names no rule".to_owned());
    }
    if state.approvals().any(|view| view.approval == data.approval) {
        return Err("an approval is recorded once".to_owned());
    }
    let run = required(
        state.run_mut(&data.run),
        "an approval must belong to a started run",
    )?;
    run.status = RunStatus::Waiting;
    run.approval = Some(data.approval);
    // The card shows the directory the run works in, so the User answers
    // knowing where the action lands. A record written before runs named a
    // directory has none to project.
    let cwd = run.cwd.clone();
    let subagent_title = run.subagent_title.clone();
    super::board::apply_run_waiting(state, data.run, true);
    state.push_approval(ApprovalView {
        approval: data.approval,
        run: data.run,
        bot: data.bot,
        computer: data.computer,
        chat: data.chat,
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
        rule: data.approval_rule,
        lasting_scope: data.lasting_scope,
        lasting_scope_display: data.lasting_scope_display,
        server: data.server,
        skill: data.skill,
        script: data.script,
        script_sha256: data.script_sha256,
        grant_folder: data.grant_folder,
        cwd,
        path_style: data.path_style,
        cautions: data.cautions,
        decided: None,
        expires_at: data.expires_at,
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
pub(super) fn apply_expired<S>(
    state: &mut S,
    event: &Event,
    data: ApprovalExpired,
) -> Result<(), String>
where
    S: StateAccess,
{
    let approval = state
        .approval(&data.approval)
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
    let run = required(
        state.run(&data.run),
        "an expired approval must belong to a started run",
    )?;
    if run.status != RunStatus::Waiting || run.approval != Some(data.approval) {
        return Err("an approval expires only while its run waits for it".to_owned());
    }
    state
        .approval_mut(&data.approval)
        .ok_or("an expired approval must have been requested")?
        .expired = true;
    let run = required(
        state.run_mut(&data.run),
        "an expired approval must belong to a started run",
    )?;
    run.approval = None;
    run.status = RunStatus::Running;
    super::board::apply_run_waiting(state, data.run, false);
    // The action never ran. Its resumed step reads this exact tool result and
    // records the call as skipped, so no replay can execute it later.
    let skip = neha::record::SkippedCall {
        call: approval.call.clone(),
        text: "expired".to_owned(),
        index: Some(approval.index),
    };
    state.wait_skip_entry(data.run).push(skip);
    state.follow_run(data.run)?;
    Ok(())
}

/// Applies the acting User's answer to one Approval.
pub(super) fn apply_decided<S>(
    state: &mut S,
    event: &Event,
    data: ApprovalDecided,
) -> Result<(), String>
where
    S: StateAccess,
{
    let approval = state
        .approval(&data.approval)
        .ok_or("a decided approval must have been requested")?;
    if approval.decided.is_some() || approval.expired {
        return Err("an approval is decided once".to_owned());
    }
    if approval.run != data.run {
        return Err("a decided approval must name its run".to_owned());
    }
    let chat = approval.chat;
    let answered = if approval.reason == ApprovalReason::SpaceManagement {
        state.may_answer_space_management(approval.bot, approval.acting, data.user)
    } else if state.group(&chat).is_some() {
        state
            .group_role(chat, data.user)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
    } else {
        approval.acting == data.user
    };
    if !answered
        || event.acting != Some(data.user)
        || !matches!(event.author, Author::User(author) if author == data.user)
    {
        return Err("an approval is answered by its acting User".to_owned());
    }

    if approval.reason == ApprovalReason::SpaceManagement
        && data.lasting
        && neha_loop::tools::space_management_lasting_scope(&approval.tool, &approval.arguments)
            .is_none()
    {
        return Err("a one-shot Space management approval cannot last".to_owned());
    }
    let (allow, reason, bot, acting, computer, scope, chat) = {
        let approval = state
            .approval_mut(&data.approval)
            .ok_or("a decided approval must have been requested")?;
        approval.decided = Some(data.allow);
        (
            data.allow,
            approval.reason,
            approval.bot,
            approval.acting,
            approval.computer,
            approval.grant_folder.clone(),
            approval.chat,
        )
    };
    let group = state.group(&chat).is_some();
    let run = required(
        state.run_mut(&data.run),
        "a decided approval must belong to a started run",
    )?;
    if run.approval == Some(data.approval) {
        run.approval = None;
    }
    if allow {
        run.status = RunStatus::Running;
    }
    // Consent sets are written only after the Run lookup succeeds, matching
    // the legacy reducer's observable partial-update order.
    if allow {
        if !group && reason == ApprovalReason::FirstUseLocal {
            state.insert_first_use_allowed((bot, acting, computer));
        }
        if !group && reason == ApprovalReason::FirstAppControl {
            state.insert_app_control_run(data.run);
        }
        if !group && reason == ApprovalReason::FirstScreenUse {
            // The answer covers every later screen action of the run it was
            // given in, whether or not it also lasts. A lasting answer's
            // rules carry the consent for later runs.
            state.insert_screen_run(data.run);
        }
        if reason == ApprovalReason::Grant && !group {
            // The owner answered a grant card, which names the Bot, the
            // folder, and the machine: that also answers the first use of
            // this machine.
            state.insert_first_use_allowed((bot, acting, computer));
        }
    }
    if allow && reason == ApprovalReason::Grant {
        // The folder is allowed for the action this answer resumed, whether or
        // not the answer also lasts for later runs. A lasting answer updates
        // the Bot, which the run's pinned access deliberately ignores.
        if let Lookup::Loaded(run) = state.run_mut(&data.run) {
            run.once_grant = scope;
        }
    }
    state.follow_run(data.run)?;
    if allow {
        super::board::apply_run_waiting(state, data.run, false);
    }
    Ok(())
}

/// Adds a lasting Rule made by its User.
pub(super) fn apply_rule_added<S>(
    state: &mut S,
    event: &Event,
    data: ApprovalRuleAdded,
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
    if state.rules().any(|rule| rule.rule == data.approval_rule) {
        return Err("a rule is recorded once".to_owned());
    }
    state.push_rule(ApprovalRuleView {
        rule: data.approval_rule,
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
        seq: event.seq,
    });
    Ok(())
}

/// Removes a Rule as the User named by the record.
pub(super) fn apply_rule_removed<S>(
    state: &mut S,
    event: &Event,
    data: ApprovalRuleRemoved,
) -> Result<(), String>
where
    S: StateAccess,
{
    if event.acting != Some(data.user)
        || !matches!(event.author, Author::User(author) if author == data.user)
    {
        return Err("a rule is removed by the User who removed it".to_owned());
    }
    let Some(rule) = state.rule(&data.approval_rule) else {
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
    state.remove_rule(&data.approval_rule);
    Ok(())
}

impl State {
    /// Returns whether a Bot's first Local use for a User on one Computer was
    /// allowed.
    #[must_use]
    pub fn first_use_allowed(&self, bot: Id, acting: Id, computer: Id) -> bool {
        self.first_use_allowed.contains(&(bot, acting, computer))
    }

    /// Returns whether a run's User already allowed a screen action in it.
    #[must_use]
    pub fn screen_run_allowed(&self, run: Id) -> bool {
        self.screen_runs.contains(&run)
    }

    /// Returns an approval by identifier.
    #[must_use]
    pub fn approval(&self, approval: Id) -> Option<&ApprovalView> {
        self.approvals.iter().find(|view| view.approval == approval)
    }

    /// Returns whether a run's source Message was written by a User.
    ///
    /// Attendance is not stored state: a Bot-authored handoff is unattended,
    /// and every other source is unattended too. This projection derivation is
    /// the one authority for request expiry.
    #[must_use]
    pub fn attended(&self, run: &RunView) -> bool {
        if matches!(
            run.origin,
            neha::record::RunOrigin::Automation
                | neha::record::RunOrigin::Subagent
                | neha::record::RunOrigin::SubagentDelivery
        ) {
            return false;
        }
        self.messages
            .iter()
            .find(|message| message.id == run.message)
            .is_some_and(|message| matches!(message.author, Author::User(_)))
    }

    /// Returns the approvals that still wait for their acting User.
    ///
    /// A stopped run ends the request that waited: its approval keeps its place
    /// in the record but no longer waits, so no client can answer it.
    #[must_use]
    pub fn approvals_for(&self, acting: Id, chat: Option<Id>) -> Vec<&ApprovalView> {
        self.approvals
            .iter()
            .filter(|view| view.acting == acting && view.decided.is_none())
            .filter(|view| chat.is_none_or(|chat| view.chat == chat))
            .filter(|view| {
                self.runs.get(&view.run).is_some_and(|run| {
                    run.status == RunStatus::Waiting && run.approval == Some(view.approval)
                })
            })
            .collect()
    }

    /// Returns the Approval projections visible in a Conversation.
    #[must_use]
    pub fn approvals_visible_in(&self, conversation: Id, account: Id) -> Vec<ApprovalAudienceView> {
        if !self.reads_conversation(conversation, account) {
            return Vec::new();
        }
        self.approvals
            .iter()
            .filter(|view| view.chat == conversation)
            .filter(|view| {
                self.runs.get(&view.run).is_some_and(|run| {
                    run.status == RunStatus::Waiting && run.approval == Some(view.approval)
                })
            })
            .map(|view| ApprovalAudienceView {
                approval: view.approval,
                conversation,
                thread: self
                    .runs
                    .get(&view.run)
                    .and_then(|run| {
                        self.messages
                            .iter()
                            .find(|message| message.id == run.message)
                    })
                    .map(|message| message.thread_id.unwrap_or(message.id)),
                bot: view.bot,
                computer: view.computer,
                subagent_title: view.subagent_title.clone(),
                action: view.action,
                tool: view.tool.clone(),
                arguments: Some(view.arguments.clone()),
                summary: view.summary.clone(),
                reason: view.reason,
                cautions: view.cautions.clone(),
                lasting_scope: view.lasting_scope.clone(),
                cwd: view.cwd.clone(),
                waiting_on: view.acting,
                decided: view.decided,
                expires_at: view.expires_at,
                expired: view.expired,
                can_answer: (if view.reason == ApprovalReason::SpaceManagement {
                    self.may_answer_space_management(view.bot, view.acting, account)
                } else if self.groups.contains_key(&conversation) {
                    self.group_role(conversation, account)
                        .is_some_and(|role| role.includes(GroupRole::Post))
                } else {
                    view.acting == account
                }) && view.decided.is_none()
                    && !view.expired
                    && self.runs.get(&view.run).is_some_and(|run| {
                        run.status == RunStatus::Waiting && run.approval == Some(view.approval)
                    }),
            })
            .collect()
    }

    /// Returns the rules of one Bot.
    #[must_use]
    pub fn rules_of(&self, bot: Id) -> Vec<&ApprovalRuleView> {
        self.rules.iter().filter(|rule| rule.bot == bot).collect()
    }

    /// Returns the latest approval of one run.
    #[must_use]
    pub fn latest_approval(&self, run: Id) -> Option<&ApprovalView> {
        self.approvals
            .iter()
            .filter(|view| view.run == run)
            .max_by_key(|view| view.seq)
    }
}
