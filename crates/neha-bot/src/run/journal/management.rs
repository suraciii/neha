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
        let (management, ssh_target) = {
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
            (management, ssh_target)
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
            (
                run,
                bot,
                card.lasting_scope,
                card.rule,
                space_management_summary(&state, self.log.acting, &management, ssh_plan.as_ref()),
                card.reviewable,
                card.approval_mode,
                created_bots,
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
        ) = plan;
        let mut review_reason = None;
        let mut review_unavailable = false;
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
                } => {
                    review_reason = reason;
                    review_unavailable = unavailable;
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
            review_reason,
            review_unavailable,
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
