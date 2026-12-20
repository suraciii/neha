//! Auto review waits and cards for tainted writes.
//!
//! Reviews a tainted Standing Work write and records the review card a
//! Memory or Standing Work call waits on.

use neha::id::Id;
use neha_loop::{LoopError, RecordedCall as LoopCall};

use super::approval;
use super::approval_card::{
    ApprovalCardCall, ApprovalCardDraft, AutoReviewOutcome, AutoReviewPolicy,
    record_approval_requested, run_auto_review,
};
use super::recorder::RunRecorder;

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
        match run_auto_review(
            &self.log,
            self.reasoning_redactor,
            self.meter.as_deref(),
            &call.tool,
            None,
            &call.arguments,
            AutoReviewPolicy {
                // No reviewer falls back to Standard: a create or update
                // still asks the User, while a routine Standing Work call
                // keeps running. A reviewer that asked or could not answer
                // always leaves the card.
                allow_without_target: !ask_tainted_write,
                allow_on_error: false,
            },
        )
        .await?
        {
            AutoReviewOutcome::Allow { .. } => Ok(None),
            AutoReviewOutcome::Ask { reason } => {
                self.write_review_card(step, call, action, skipped, handoff, reason.as_deref())
                    .await?;
                Ok(Some(neha_loop::Authorization::Wait(
                    neha_loop::Dispatched::default(),
                )))
            }
        }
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
        let draft = ApprovalCardDraft {
            cwd: self.log.cwd.clone(),
            path_style: Some(path_style),
            review_reason: reason.map(str::to_owned),
            ..ApprovalCardDraft::new(
                bot,
                computer,
                self.log.chat,
                call.tool.clone(),
                call.tool.clone(),
                neha::record::ApprovalReason::Review,
                Vec::new(),
            )
        };
        record_approval_requested(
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
        .await?;

        Ok(())
    }
}
