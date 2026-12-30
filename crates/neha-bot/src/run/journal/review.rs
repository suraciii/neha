//! Auto review waits and cards for tainted writes.
//!
//! Reviews a tainted Automation write and records the review card a
//! Memory or Automation call waits on.

use neha::id::Id;
use neha_loop::{LoopError, RecordedCall as LoopCall};

use super::approval;
use super::approval_card::{
    ApprovalCardCall, ApprovalCardDraft, AutoReviewOutcome, AutoReviewPolicy,
    record_approval_requested, run_auto_review,
};
use super::recorder::RunRecorder;

/// Returns whether Minimal prompts may skip a tainted Automation write.
///
/// A tainted `automation_create` or `automation_update` is never skipped, so
/// outside content can never silently add or rewrite the owner's automations;
/// the reviewer still fails closed to the User. Routine tainted Automation
/// writes in the owner's watched solo work keep their Minimal prompts skip.
pub(super) fn minimal_prompts_skips_tainted_write(
    state: &neha_record::state::State,
    run: &neha_record::state::RunView,
    tool: &str,
    mode: neha::record::ApprovalMode,
) -> bool {
    let create_or_update = matches!(
        tool,
        neha_loop::tools::AUTOMATION_CREATE | neha_loop::tools::AUTOMATION_UPDATE
    );
    !create_or_update
        && mode == neha::record::ApprovalMode::NeverAsk
        && approval::minimal_prompts_may_skip_with_taint(state, run, true)
}

impl RunRecorder<'_, '_> {
    /// Reviews a tainted Automation write and waits when review asks.
    pub(super) async fn tainted_automation_wait(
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
        let create_or_update = matches!(
            call.tool.as_str(),
            neha_loop::tools::AUTOMATION_CREATE | neha_loop::tools::AUTOMATION_UPDATE
        );
        // Minimal prompts skips routine Automation in the owner's watched
        // solo conversation even after external content was read, except a
        // tainted automation create or update: external content can never
        // write or rewrite the owner's automations silently.
        if mode == Some(neha::record::ApprovalMode::NeverAsk)
            && self.log.state().read().is_ok_and(|state| {
                state.runs.get(&self.log.run).is_some_and(|run| {
                    minimal_prompts_skips_tainted_write(
                        &state,
                        run,
                        &call.tool,
                        neha::record::ApprovalMode::NeverAsk,
                    )
                })
            })
        {
            return Ok(None);
        }
        // A create or update after external content never runs unasked in
        // Standard or Auto: Standard asks the User, Auto hands it to the
        // reviewer and fails closed to the card on error. Minimal prompts
        // skips a routine call only where `minimal_prompts_may_skip` admits
        // the Run above.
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
                // still asks the User, while a routine Automation call
                // keeps running. A reviewer that asked or could not answer
                // always leaves the card.
                allow_without_target: !ask_tainted_write,
                allow_on_error: false,
            },
        )
        .await?
        {
            AutoReviewOutcome::Allow { .. } => Ok(None),
            AutoReviewOutcome::Ask {
                reason,
                review_unavailable,
                review_failed,
            } => Ok(Some(
                self.write_review_card(
                    step,
                    call,
                    action,
                    skipped,
                    handoff,
                    reason.as_deref(),
                    review_unavailable,
                    review_failed,
                )
                .await?,
            )),
        }
    }

    /// Reviews a tainted solo Board or Group creation and waits when review asks.
    ///
    /// In an untainted owner 1:1 Chat, creating a private Board or Group with
    /// this Bot runs directly. Once the Run read external content, Auto review
    /// (failing closed to the User when unavailable or on error) ensures
    /// untrusted input cannot silently create containers.
    pub(super) async fn tainted_self_container_wait(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
    ) -> Result<Option<neha_loop::Authorization>, LoopError> {
        let denied = self.log.state().read().is_ok_and(|state| {
            state.was_denied_in_run(self.log.run, &call.tool, None, &call.arguments)
        });
        if denied {
            return Ok(Some(neha_loop::Authorization::Refuse(
                "The user denied this action. Do not retry it; continue without it.".to_owned(),
            )));
        }
        if !self.external_taint {
            return Ok(None);
        }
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
            AutoReviewOutcome::Allow { .. } => Ok(None),
            AutoReviewOutcome::Ask {
                reason,
                review_unavailable,
                review_failed,
            } => Ok(Some(
                self.write_review_card(
                    step,
                    call,
                    action,
                    skipped,
                    handoff,
                    reason.as_deref(),
                    review_unavailable,
                    review_failed,
                )
                .await?,
            )),
        }
    }

    /// Writes one Auto review card for a call the reviewer wants the User to
    /// answer, so a durable memory write can still run after an explicit yes.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn write_review_card(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
        reason: Option<&str>,
        review_unavailable: bool,
        review_failed: bool,
    ) -> Result<neha_loop::Authorization, LoopError> {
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
            review_unavailable,
            review_failed,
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
