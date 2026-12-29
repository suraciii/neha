//! The Space management approval flow of one Run.
//!
//! Preflights one management call, asks Auto review when it may judge the
//! write, and records the approval card the Model waits on.

use neha::id::Id;
use neha::record::ApprovalReason;
use neha_loop::{LoopError, RecordedCall as LoopCall};

use super::answers::{
    ManagementGate, ManagementReview, created_bots_in_run, management_gate,
    management_review_fallback, space_management_summary,
};
use super::approval_card::{
    ApprovalCardCall, ApprovalCardDraft, AutoReviewOutcome, AutoReviewPolicy,
    record_approval_requested, run_auto_review,
};
use super::recorder::RunRecorder;

impl RunRecorder<'_, '_> {
    pub(super) async fn approve_space_management(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
    ) -> Result<neha_loop::Authorization, LoopError> {
        let (management, ssh_target, mcp_target) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
                .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?
                .clone();
            if state.was_denied_in_run(self.log.run, &call.tool, None, &call.arguments) {
                return Ok(neha_loop::Authorization::Refuse(
                    "You already tried this action and the user denied it. Do not retry it."
                        .to_owned(),
                ));
            }
            if !state.manages_space(run.bot, run.acting) {
                return Ok(neha_loop::Authorization::Refuse(
                    "this Run cannot manage the acting User's Space".to_owned(),
                ));
            }
            if run.subagent.is_some() {
                return Ok(neha_loop::Authorization::Refuse(
                    "a Subagent does not manage the Space".to_owned(),
                ));
            }
            // Approval, rules, and the summary read the same typed call the
            // command dispatcher runs. A shape the parser refuses never reaches
            // a classification that could disagree with what would execute.
            let management =
                match neha_loop::tools::space_management_call(&call.tool, &call.arguments) {
                    Ok(management) => management,
                    Err(error) => {
                        return Ok(neha_loop::Authorization::Refuse(format!(
                            "these Space management arguments are not valid: {error}"
                        )));
                    }
                };
            if let neha_loop::tools::SpaceManagementCall::DeleteBot { bot } = management
                && bot == run.bot
            {
                return Ok(neha_loop::Authorization::Refuse(
                    "a Bot cannot delete the Bot running this call".to_owned(),
                ));
            }
            // The card must not promise a name the rename step would refuse
            // after the pairing claim already committed.
            if let neha_loop::tools::SpaceManagementCall::AddComputer(arguments) = &management
                && let Some(name) = arguments.name.as_deref()
            {
                let name = name.trim();
                if name.is_empty() {
                    return Ok(neha_loop::Authorization::Refuse(
                        "a Computer needs a name".to_owned(),
                    ));
                }
                if name.chars().count() > 64 {
                    return Ok(neha_loop::Authorization::Refuse(
                        "a Computer name is at most 64 characters".to_owned(),
                    ));
                }
            }
            // A remote MCP URL install is only for a Space Admin and only for
            // a Bot that Admin owns. The host preflight repeats both checks;
            // this state read fails closed before any Vault lookup or network
            // probe.
            let mcp_target = match &management {
                neha_loop::tools::SpaceManagementCall::InstallMcpUrl(arguments) => {
                    match mcp_url_target(&state, run.acting, run.bot, arguments) {
                        Ok(target) => Some((target, arguments.url.clone(), arguments.name.clone())),
                        Err(reason) => {
                            return Ok(neha_loop::Authorization::Refuse(reason));
                        }
                    }
                }
                _ => None,
            };
            if management.is_read() {
                return Ok(neha_loop::Authorization::Allow(
                    neha_loop::Dispatched::default(),
                ));
            }
            // An SSH Computer create resolves its Vault entry's public metadata
            // and endpoint before any network probe; the probe itself runs
            // without the state lock held.
            let ssh_target = match &management {
                neha_loop::tools::SpaceManagementCall::AddSshComputer(arguments) => {
                    match crate::run::ssh_plan::ssh_create_target(
                        self.log.state(),
                        run.acting,
                        run.bot,
                        self.log.run,
                        arguments,
                    ) {
                        Ok(target) => Some(target),
                        Err(error) => {
                            return Ok(neha_loop::Authorization::Refuse(error.to_string()));
                        }
                    }
                }
                _ => None,
            };
            (management, ssh_target, mcp_target)
        };
        // A remote MCP URL install cannot carry a Vault secret and, in a Run
        // that already read outside content, may only name an already grounded
        // host; both checks run without the state lock and before any network
        // probe. The host then applies deployment policy, installed-plugin
        // triage, discovery, and builds the summary the card shows.
        let mcp_install = match &mcp_target {
            Some((target, url, name)) => {
                if let Err(reason) = crate::run::check_mcp_url_for_log(
                    &self.log,
                    url,
                    self.external_taint,
                    name.as_deref().as_slice(),
                )
                .await
                {
                    return Ok(neha_loop::Authorization::Refuse(reason));
                }
                match self
                    .log
                    .host()
                    .preflight_mcp_url_install(self.log.acting, *target, url, name.as_deref())
                    .await
                {
                    Ok(Some((plan, summary))) => {
                        let texts = [
                            Some(summary.as_str()),
                            Some(plan.name.as_str()),
                            plan.version.as_deref(),
                            plan.description.as_deref(),
                            plan.homepage.as_deref(),
                        ];
                        if let Err(reason) =
                            super::mcp_url::check_texts(&self.log, texts.into_iter().flatten())
                                .await
                        {
                            return Ok(neha_loop::Authorization::Refuse(reason));
                        }
                        Some((plan, summary))
                    }
                    // The same URL is already installed, enabled, and bound to
                    // this Bot: the call may finish read-only without a card.
                    Ok(None) => {
                        return Ok(neha_loop::Authorization::Allow(
                            neha_loop::Dispatched::default(),
                        ));
                    }
                    Err(error) => {
                        return Ok(neha_loop::Authorization::Refuse(error.message().to_owned()));
                    }
                }
            }
            None => None,
        };
        // The preflight probe dials the host without a credential and pins the
        // host key it presents. It runs between two state reads, never while
        // the state lock is held.
        let ssh_plan = match &ssh_target {
            Some(target) => match self.log.plane.computer.preflight_ssh_create(target).await {
                Ok(plan) => Some(plan),
                Err(error) => {
                    return Ok(neha_loop::Authorization::Refuse(error.to_string()));
                }
            },
            None => None,
        };
        let plan = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
                .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?
                .clone();
            let bot = state
                .bots
                .get(&run.bot)
                .ok_or_else(|| LoopError::Record("the Bot is gone".to_owned()))?
                .clone();
            if state.was_denied_in_run(self.log.run, &call.tool, None, &call.arguments) {
                return Ok(neha_loop::Authorization::Refuse(
                    "You already tried this action and the user denied it. Do not retry it."
                        .to_owned(),
                ));
            }
            if !state.manages_space(run.bot, run.acting) {
                return Ok(neha_loop::Authorization::Refuse(
                    "this Run cannot manage the acting User's Space".to_owned(),
                ));
            }
            if run.subagent.is_some() {
                return Ok(neha_loop::Authorization::Refuse(
                    "a Subagent does not manage the Space".to_owned(),
                ));
            }
            if let neha_loop::tools::SpaceManagementCall::InstallMcpUrl(arguments) = &management {
                let target = match mcp_url_target(&state, run.acting, run.bot, arguments) {
                    Ok(target) => target,
                    Err(reason) => {
                        return Ok(neha_loop::Authorization::Refuse(reason));
                    }
                };
                let Some((plan, _)) = &mcp_install else {
                    return Ok(neha_loop::Authorization::Refuse(
                        "the remote MCP URL was not preflighted".to_owned(),
                    ));
                };
                if plan.bot_id != target || plan.url != arguments.url {
                    return Ok(neha_loop::Authorization::Refuse(
                        "the remote MCP URL preflight did not match the requested address and Bot"
                            .to_owned(),
                    ));
                }
            }
            let mut created_bots = self.created_bots.clone();
            created_bots.extend(created_bots_in_run(&run));
            let target_update_capability = match &management {
                neha_loop::tools::SpaceManagementCall::UpdateComputer(arguments) => self
                    .log
                    .links()
                    .computer_update_capability(arguments.computer),
                _ => None,
            };
            let review = ManagementReview {
                state: &state,
                acting: self.log.acting,
                run: &run,
                bot: &bot,
                call,
                management: &management,
                created_bots: &created_bots,
                external_taint: self.external_taint,
                cwd: self.log.cwd.as_deref(),
                target_update_capability: target_update_capability.clone(),
            };
            let gate = management_gate(&review);
            let ManagementGate::Ask(card) = gate else {
                return Ok(neha_loop::Authorization::Allow(
                    neha_loop::Dispatched::default(),
                ));
            };
            // The host's summary is the card's server-generated prose: name,
            // exact URL, target Bot, tool count/sample, and sign-in hint. Keep
            // it whole rather than reducing it to a generic management line.
            let summary = match &mcp_install {
                Some((_, summary)) => summary.clone(),
                None => space_management_summary(
                    &state,
                    self.log.acting,
                    &management,
                    ssh_plan.as_ref(),
                ),
            };
            (
                run,
                bot,
                card.lasting_scope,
                card.rule,
                summary,
                card.reviewable,
                card.approval_mode,
                created_bots,
                mcp_install.as_ref().map(|(plan, _)| plan.clone()),
            )
        };
        let (
            run,
            bot,
            mut lasting_scope,
            mut rule,
            mut summary,
            reviewable,
            approval_mode,
            created_bots,
            mcp_url_plan,
        ) = plan;
        let mut review_reason = None;
        let mut review_unavailable = false;
        let mut review_failed = false;
        // Auto review judges a routine management write when the User chose
        // Auto. Minimal prompts skips routine management itself in the
        // owner's watched solo conversation; a shared or unattended Run keeps
        // its card.
        if reviewable {
            match run_auto_review(
                &self.log,
                self.reasoning_redactor,
                self.meter.as_deref(),
                &call.tool,
                None,
                &call.arguments,
                AutoReviewPolicy {
                    allow_without_target: false,
                    allow_on_error: false,
                },
            )
            .await?
            {
                AutoReviewOutcome::Allow { reviewed } => {
                    // Only a reviewer Allow reaches an allowed card: the policy
                    // asks when no reviewer resolves or the review fails.
                    if reviewed {
                        let checked = self.log.state().read().map(|state| {
                            let target_update_capability = match &management {
                                neha_loop::tools::SpaceManagementCall::UpdateComputer(
                                    arguments,
                                ) => self
                                    .log
                                    .links()
                                    .computer_update_capability(arguments.computer),
                                _ => None,
                            };
                            let review = ManagementReview {
                                state: &state,
                                acting: self.log.acting,
                                run: &run,
                                bot: &bot,
                                call,
                                management: &management,
                                created_bots: &created_bots,
                                external_taint: self.external_taint,
                                cwd: self.log.cwd.as_deref(),
                                target_update_capability,
                            };
                            management_review_fallback(&review, approval_mode, ssh_plan.as_ref())
                        });
                        match checked {
                            Ok(None) => {
                                return Ok(neha_loop::Authorization::Allow(
                                    neha_loop::Dispatched::default(),
                                ));
                            }
                            Ok(Some(fresh)) => {
                                summary = fresh.summary;
                                rule = fresh.rule;
                                lasting_scope = fresh.lasting_scope;
                            }
                            // The State is unreadable, so the review cannot be
                            // accepted; the card still waits for the User.
                            Err(_) => {}
                        }
                    }
                }
                AutoReviewOutcome::Ask {
                    reason,
                    review_unavailable: unavailable,
                    review_failed: failed,
                } => {
                    review_reason = reason;
                    review_unavailable = unavailable;
                    review_failed = failed;
                }
            }
        }
        let index = self.call_index(step, call)?;
        let computer = run.computer.unwrap_or(bot.computer);
        // An SSH Computer card pins the host key the preflight probe observed
        // and the exact credential entry and settings it planned for. Execution
        // compares both before it dials or records anything.
        let draft = ApprovalCardDraft {
            rule,
            lasting_scope: lasting_scope.clone(),
            lasting_scope_display: lasting_scope,
            cwd: self.log.cwd.clone(),
            path_style: Some(self.log.links().path_style(computer)),
            ssh_host_key_fingerprint: ssh_plan
                .as_ref()
                .map(|plan| plan.host_key_fingerprint.clone()),
            ssh_settings: ssh_plan.as_ref().map(|plan| plan.settings_digest.clone()),
            mcp_url_plan,
            review_reason,
            review_unavailable,
            review_failed,
            // Every Space management write keeps this reason: the answerability
            // rule and the push audience identify a management card by it. A
            // "Review" card is the user-facing meaning of asking, not a reason
            // value; the taint is what forced the card, not what kind it is.
            ..ApprovalCardDraft::new(
                bot.id,
                computer,
                run.chat,
                call.tool.clone(),
                summary,
                ApprovalReason::SpaceManagement,
                Vec::new(),
            )
        };
        if let Some(refusal) = record_approval_requested(
            &self.log,
            self.reasoning_redactor,
            ApprovalCardCall {
                call,
                step,
                action,
                index,
                skipped,
                handoff,
            },
            draft,
        )
        .await?
        {
            return Ok(neha_loop::Authorization::Refuse(refusal));
        }
        Ok(neha_loop::Authorization::Wait(
            neha_loop::Dispatched::default(),
        ))
    }
}

/// Resolves and authorizes the Bot one remote MCP URL install targets.
///
/// Only a Space Admin may install an MCP URL, and only for a Bot they own. An
/// absent `bot` names the Primary Bot running the call. The host preflight
/// repeats both checks against its own state, and the approval execution
/// repeats them again before it writes.
fn mcp_url_target(
    state: &neha_record::state::State,
    acting: Id,
    running_bot: Id,
    arguments: &neha_loop::tools::InstallMcpUrlArgs,
) -> Result<Id, String> {
    if !state.users.get(&acting).is_some_and(|user| user.is_admin()) {
        return Err(
            "only a Space Admin can install a remote MCP server; offer the user a Plugins preview with present_action instead"
                .to_owned(),
        );
    }
    let target = arguments.bot.unwrap_or(running_bot);
    if state.owned_bot(target, acting).is_none() {
        return Err("choose a Bot you own".to_owned());
    }
    Ok(target)
}
