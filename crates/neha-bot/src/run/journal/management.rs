//! The Space management approval flow of one Run.
//!
//! Preflights one management call, asks Auto review when it may judge the
//! write, and records the approval card the Model waits on.

use neha::id::Id;
use neha::record::{ApprovalReason, Caution, EventKind};
use neha_loop::{LoopError, RecordedCall as LoopCall};
use serde_json::json;

use crate::run::auto_review::ApprovalGate;

use super::answers::{
    ManagementGate, ManagementReview, created_bots_in_run, management_gate,
    management_review_fallback, space_management_summary,
};
use super::call_approval::add_approval_skips;
use super::recorder::{RunRecorder, record_arguments};

impl RunRecorder<'_> {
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
        // Auto review judges a routine management write when the User chose
        // Auto. Minimal prompts skips routine management itself in the
        // owner's watched solo conversation; a shared or unattended Run keeps
        // its card.
        let target = if reviewable {
            match approval_mode {
                neha::record::ApprovalMode::Auto => {
                    match crate::run::auto_review::effective_gate(
                        Some(self.log.deps),
                        self.log.acting,
                    )
                    .await
                    {
                        ApprovalGate::Auto(target) => Some(target),
                        _ => None,
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(target) = target {
            let decision = crate::run::auto_review::review_call(
                self.log.deps,
                &self.log,
                self.reasoning_redactor,
                &target,
                self.meter.as_deref(),
                &call.tool,
                None,
                &call.arguments,
            )
            .await?;
            if decision.allows() {
                let checked = self.log.state().read().map(|state| {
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
            } else {
                review_reason = decision.reason().map(str::to_owned);
            }
        }
        let index = self.call_index(step, call)?;
        let approval = Id::new();
        let recorded_arguments = record_arguments(
            self.reasoning_redactor,
            call.server,
            &call.tool,
            &call.arguments,
        )
        .await;
        let mut data = json!({
            "approval": approval,
            "run": self.log.run,
            "bot": bot.id,
            "computer": run.computer.unwrap_or(bot.computer),
            "chat": run.chat,
            "acting": self.log.acting,
            "action": action,
            "index": index,
            "step": step,
            "call": call.call,
            "tool": call.tool,
            "arguments": recorded_arguments.as_ref(),
            "summary": summary,
            // Every Space management write keeps this reason: the answerability
            // rule and the push audience identify a management card by it. A
            // "Review" card is the user-facing meaning of asking, not a reason
            // value; the taint is what forced the card, not what kind it is.
            "reason": ApprovalReason::SpaceManagement,
            "ambiguous": false,
            "skill": null,
            "script": null,
            "script_sha256": null,
            "rule": rule,
            "lasting_scope": lasting_scope,
            "lasting_scope_display": lasting_scope,
            "grant_folder": null,
            "cwd": self.log.cwd,
            "path_style": self
                .log.links()
                .path_style(run.computer.unwrap_or(bot.computer)),
            "cautions": Vec::<Caution>::new(),
            "decision": self.log.decision(),
            "expires_at": self.log.expires_at().await?,
        });
        if let Some(reason) = review_reason {
            data["review_reason"] = json!(reason);
        }
        // An SSH Computer card pins the host key the preflight probe observed
        // and the exact credential entry and settings it planned for. Execution
        // compares both before it dials or records anything.
        if let Some(plan) = &ssh_plan {
            data["ssh_host_key_fingerprint"] = json!(plan.host_key_fingerprint);
            data["ssh_settings"] = json!(plan.settings_digest);
        }
        add_approval_skips(&mut data, skipped, handoff);
        let drafts = vec![self.log.bot_draft(EventKind::ApprovalRequested, data)];
        self.log.append(drafts).await?;
        Ok(neha_loop::Authorization::Wait(
            neha_loop::Dispatched::default(),
        ))
    }
}
