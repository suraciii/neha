//! Auto review waits and cards for tainted writes.
//!
//! Reviews a tainted Standing Work write and records the review card a
//! Memory or Standing Work call waits on.

use neha::id::Id;
use neha::record::EventKind;
use neha_loop::{LoopError, RecordedCall as LoopCall};
use serde_json::json;

use crate::run::auto_review::ApprovalGate;

use super::approval;
use super::call_approval::add_approval_skips;
use super::recorder::{RunRecorder, record_arguments};

impl RunRecorder<'_> {
    /// Reviews a tainted Standing Work write and waits when review asks.
    pub(super) async fn tainted_standing_wait(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
    ) -> Result<Option<neha_loop::Authorization>, LoopError> {
        if !self.external_taint {
            return Ok(None);
        }
        let denied = self.log.state().read().is_ok_and(|state| {
            state.was_denied_in_run(self.log.run, &call.tool, None, &call.arguments)
        });
        if denied {
            return Ok(Some(neha_loop::Authorization::Refuse(
                "The user denied this action. Do not retry it; continue without it.".to_owned(),
            )));
        }
        let mode = self
            .log
            .state()
            .read()
            .ok()
            .map(|state| state.approval_mode(self.log.acting));
        // Minimal prompts skips routine Standing Work in the owner's watched
        // solo conversation even after external content was read.
        if mode == Some(neha::record::ApprovalMode::NeverAsk)
            && self.log.state().read().is_ok_and(|state| {
                state
                    .runs
                    .get(&self.log.run)
                    .is_some_and(|run| approval::minimal_prompts_may_skip(&state, run))
            })
        {
            return Ok(None);
        }
        let create_or_update = matches!(
            call.tool.as_str(),
            neha_loop::tools::AUTOMATION_CREATE | neha_loop::tools::AUTOMATION_UPDATE
        );
        // A create or update after external content never runs unasked in
        // Standard or Auto: Standard asks the User, Auto hands it to the
        // reviewer and fails closed to the card on error. Minimal prompts
        // skips only where `minimal_prompts_may_skip` admits the Run above.
        let ask_tainted_write = create_or_update;
        let deps = self.log.deps;
        let target = match mode {
            Some(neha::record::ApprovalMode::Auto) => {
                match crate::run::auto_review::effective_gate(Some(deps), self.log.acting).await {
                    ApprovalGate::Auto(target) => Some(target),
                    _ => None,
                }
            }
            _ => None,
        };
        let Some(target) = target else {
            if ask_tainted_write {
                // No reviewer: the User answers the tainted write directly.
                self.write_review_card(step, call, action, skipped, handoff, None)
                    .await?;
                return Ok(Some(neha_loop::Authorization::Wait(
                    neha_loop::Dispatched::default(),
                )));
            }
            return Ok(None);
        };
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
            return Ok(None);
        }

        self.write_review_card(step, call, action, skipped, handoff, decision.reason())
            .await?;
        Ok(Some(neha_loop::Authorization::Wait(
            neha_loop::Dispatched::default(),
        )))
    }

    /// Writes one Auto review card for a call the reviewer wants the User to
    /// answer, so a durable memory write can still run after an explicit yes.
    pub(super) async fn write_review_card(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
        reason: Option<&str>,
    ) -> Result<(), LoopError> {
        let (bot, computer, path_style) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
                .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
            let bot = state
                .bots
                .get(&run.bot)
                .ok_or_else(|| LoopError::Record("the Bot is gone".to_owned()))?;
            let computer = run.computer.unwrap_or(bot.computer);
            (bot.id, computer, self.log.links().path_style(computer))
        };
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
            "bot": bot,
            "computer": computer,
            "chat": self.log.chat,
            "acting": self.log.acting,
            "action": action,
            "index": index,
            "step": step,
            "call": call.call,
            "tool": call.tool,
            "arguments": recorded_arguments.as_ref(),
            "summary": call.tool,
            "reason": neha::record::ApprovalReason::Review,
            "ambiguous": false,
            "rule": null,
            "lasting_scope": null,
            "lasting_scope_display": null,
            "grant_folder": null,
            "cwd": self.log.cwd,
            "path_style": path_style,
            "cautions": Vec::<neha::record::Caution>::new(),
            "decision": self.log.decision(),
            "expires_at": self.log.expires_at().await?,
        });
        if let Some(reason) = reason {
            data["review_reason"] = json!(reason);
        }
        add_approval_skips(&mut data, skipped, handoff);
        self.log
            .append(vec![self.log.bot_draft(EventKind::ApprovalRequested, data)])
            .await?;

        Ok(())
    }
}
