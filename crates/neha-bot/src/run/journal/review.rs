//! Auto review waits and cards for tainted writes.
//!
//! Reviews a tainted Automation write and records the review card a
//! Memory or Automation call waits on.

use neha::id::Id;
use neha::record::{ApprovalMode, Caution, GroupMemberRef};
use neha_loop::{LoopError, RecordedCall as LoopCall};
use neha_record::approval_text::{clip_summary, sanitize_text};
use neha_record::state::{
    ContainerKind, StateAccess, WritableTarget, is_solo_owner_container,
    resolve_writable_target_container,
};
use serde_json::Value;

use super::approval;
use super::approval_card::{
    ApprovalCardCall, ApprovalCardDraft, AutoReviewOutcome, AutoReviewPolicy,
    record_approval_requested, run_auto_review,
};
use super::log::RunLog;
use super::recorder::RunRecorder;

/// The review reason a shared-container cross-container write card carries.
const SHARED_CROSS_CONTAINER_REVIEW_REASON: &str =
    "Cross-container write to a shared Group or Board requires one-time confirmation.";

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
    /// Reviews one cross-container structured tracking write and waits when it
    /// needs a one-time human answer.
    ///
    /// A solo owner container with a clean Run runs directly, aligning with
    /// `create_task`. A shared Group or Board always writes an RAR-style
    /// one-time Review card (`Caution::SharesData`, no lasting scope) that
    /// Minimal prompts and Auto review cannot skip. A tainted solo container
    /// goes through Auto review and fails closed to the same card when the
    /// reviewer asks, is unavailable, or errors.
    pub(super) async fn cross_container_write_wait(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
    ) -> Result<Option<neha_loop::Authorization>, LoopError> {
        let requested_group = call
            .arguments
            .get("group")
            .and_then(Value::as_str)
            .and_then(|raw| raw.parse::<Id>().ok());
        let target = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let Some(run) = state.runs.get(&self.log.run) else {
                return Ok(None);
            };
            match resolve_writable_target_container(&state, run, requested_group) {
                Ok(target) if target.cross_container => target,
                _ => return Ok(None),
            }
        };
        if call.tool == neha_loop::tools::TASK_ATTACH
            && call
                .arguments
                .get("thread")
                .and_then(Value::as_str)
                .and_then(|raw| raw.parse::<Id>().ok())
                .is_none()
        {
            // A missing Thread is answered by the execution layer's guidance,
            // not by an approval card for an incomplete call.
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
        let summary = cross_container_write_summary(&self.log, target, call).await?;
        if target.is_shared {
            return Ok(Some(
                self.write_approval_card(
                    step,
                    call,
                    action,
                    skipped,
                    handoff,
                    summary,
                    vec![Caution::SharesData],
                    Some(SHARED_CROSS_CONTAINER_REVIEW_REASON.to_owned()),
                    false,
                    false,
                )
                .await?,
            ));
        }
        let hot_tainted = self.log.state().read().is_ok_and(|state| {
            neha_record::state::taint::run_external_tainted_hot(&state, self.log.run)
        });
        if !self.external_taint && !hot_tainted {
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
            AutoReviewOutcome::Allow { reviewed: true } => {
                // The reviewer judged the state the gate read. A mode change or
                // a target that became shared while it thought wins over that
                // answer and asks the User once.
                let still_allowed = self.log.state().read().is_ok_and(|state| {
                    state.approval_mode(self.log.acting) == ApprovalMode::Auto
                        && state.runs.get(&self.log.run).is_some_and(|run| {
                            matches!(
                                resolve_writable_target_container(&state, run, requested_group),
                                Ok(current)
                                    if current.container == target.container && !current.is_shared
                            )
                        })
                });
                if still_allowed {
                    return Ok(None);
                }
                Ok(Some(
                    self.write_approval_card(
                        step,
                        call,
                        action,
                        skipped,
                        handoff,
                        summary,
                        vec![Caution::SharesData],
                        None,
                        false,
                        false,
                    )
                    .await?,
                ))
            }
            AutoReviewOutcome::Allow { reviewed: false } => Ok(Some(
                self.write_approval_card(
                    step,
                    call,
                    action,
                    skipped,
                    handoff,
                    summary,
                    vec![Caution::SharesData],
                    None,
                    false,
                    false,
                )
                .await?,
            )),
            AutoReviewOutcome::Ask {
                reason,
                review_unavailable,
                review_failed,
            } => Ok(Some(
                self.write_approval_card(
                    step,
                    call,
                    action,
                    skipped,
                    handoff,
                    summary,
                    vec![Caution::SharesData],
                    reason,
                    review_unavailable,
                    review_failed,
                )
                .await?,
            )),
        }
    }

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
        if call.tool == neha_loop::tools::CREATE_TASK {
            return self
                .cross_container_write_wait(step, call, action, skipped, handoff)
                .await;
        }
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
        self.write_approval_card(
            step,
            call,
            action,
            skipped,
            handoff,
            call.tool.clone(),
            Vec::new(),
            reason.map(str::to_owned),
            review_unavailable,
            review_failed,
        )
        .await
    }

    /// Writes one one-time Review card with the given summary and cautions.
    #[allow(clippy::too_many_arguments)]
    async fn write_approval_card(
        &mut self,
        step: u32,
        call: &LoopCall,
        action: Id,
        skipped: &[neha::record::SkippedCall],
        handoff: bool,
        summary: String,
        cautions: Vec<Caution>,
        review_reason: Option<String>,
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
            review_reason,
            review_unavailable,
            review_failed,
            ..ApprovalCardDraft::new(
                bot,
                computer,
                self.log.chat,
                call.tool.clone(),
                summary,
                neha::record::ApprovalReason::Review,
                cautions,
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

/// Builds the structured RAR summary for one cross-container tracking write.
///
/// The summary names the target container and its visibility, the action, the
/// concrete Thread, Task, or new Task target with a readable preview, and the
/// key action parameters, then sanitizes control characters and clips it.
async fn cross_container_write_summary(
    log: &RunLog<'_>,
    target: WritableTarget,
    call: &LoopCall,
) -> Result<String, LoopError> {
    let (kind, name, everyone, users, solo) = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        match state.container_kind(target.container) {
            Some(ContainerKind::Group) => {
                let group = state
                    .groups
                    .get(&target.container)
                    .ok_or_else(|| LoopError::Record("the target Group is gone".to_owned()))?;
                (
                    "Group",
                    group.name.clone(),
                    group.everyone.is_some(),
                    count_users(&group.members),
                    is_solo_owner_container(&*state, target.container, log.acting),
                )
            }
            Some(ContainerKind::Board) => {
                let board = state
                    .boards
                    .get(&target.container)
                    .ok_or_else(|| LoopError::Record("the target Board is gone".to_owned()))?;
                (
                    "Board",
                    board.name.clone(),
                    board.everyone.is_some(),
                    count_users(&board.members),
                    is_solo_owner_container(&*state, target.container, log.acting),
                )
            }
            _ => {
                return Err(LoopError::Record(
                    "the target container is not a Group or Board".to_owned(),
                ));
            }
        }
    };
    let visibility = if solo {
        format!("solo {kind} \"{}\"", clip_chars(&name, 80))
    } else if everyone {
        format!("shared {kind} \"{}\" (everyone)", clip_chars(&name, 80))
    } else {
        let noun = if users == 1 { "member" } else { "members" };
        format!(
            "shared {kind} \"{}\" ({users} {noun})",
            clip_chars(&name, 80)
        )
    };
    let arguments = &call.arguments;
    let (object, params) = match call.tool.as_str() {
        neha_loop::tools::CREATE_TASK => {
            let title = arguments
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(|title| clip_chars(title, 80))
                .or_else(|| {
                    arguments
                        .get("text")
                        .and_then(Value::as_str)
                        .map(|text| clip_chars(&preview_line(text), 60))
                        .filter(|preview| !preview.is_empty())
                });
            let object = title.map_or_else(
                || "new Task".to_owned(),
                |title| format!("new Task \"{title}\""),
            );
            let state = arguments
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("ready");
            let mut params = format!("state={state}");
            if let Some(assignee) = short_argument_id(arguments, "assignee") {
                params.push_str(&format!(" assignee={assignee}"));
            }
            if arguments.get("start_run").and_then(Value::as_bool) == Some(true) {
                params.push_str(" start_run=true");
            }
            (object, params)
        }
        neha_loop::tools::TASK_ATTACH => {
            let thread = arguments
                .get("thread")
                .and_then(Value::as_str)
                .unwrap_or("");
            let object = if let Ok(id) = thread.parse::<Id>() {
                let preview: Option<String> = log
                    .store()
                    .reader()
                    .message_by_id(id)
                    .await
                    .ok()
                    .flatten()
                    .filter(|message| message.chat == target.container)
                    .map(|message| preview_line(&message.text))
                    .filter(|preview| !preview.is_empty());
                match preview {
                    Some(preview) => {
                        format!("thread {} \"{}\"", short_id(id), clip_chars(&preview, 60))
                    }
                    None => format!("thread {}", short_id(id)),
                }
            } else {
                format!("thread {}", clip_chars(thread, 16))
            };
            let state = arguments
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("in_progress");
            let mut params = format!("state={state}");
            if let Some(title) = string_argument(arguments, "title") {
                params.push_str(&format!(" title=\"{}\"", clip_chars(title, 60)));
            }
            if let Some(assignee) = short_argument_id(arguments, "assignee") {
                params.push_str(&format!(" assignee={assignee}"));
            }
            (object, params)
        }
        neha_loop::tools::TASK_SET_STATE => {
            let task = arguments.get("task").and_then(Value::as_str).unwrap_or("");
            let object = if let Ok(id) = task.parse::<Id>() {
                let (title, preview): (Option<String>, Option<String>) =
                    match log.store().reader().task_by_id(id).await {
                        Ok(Some(view)) if view.group == target.container => {
                            let title = view.title.filter(|title| !title.trim().is_empty());
                            let preview: Option<String> = if title.is_none() {
                                log.store()
                                    .reader()
                                    .message_by_id(view.thread)
                                    .await
                                    .ok()
                                    .flatten()
                                    .filter(|message| message.chat == target.container)
                                    .map(|message| preview_line(&message.text))
                                    .filter(|preview| !preview.is_empty())
                            } else {
                                None
                            };
                            (title, preview)
                        }
                        _ => (None, None),
                    };
                let label = title
                    .map(|title| clip_chars(title.trim(), 60))
                    .or_else(|| preview.map(|preview| clip_chars(&preview, 60)));
                match label {
                    Some(label) => format!("task {} \"{label}\"", short_id(id)),
                    None => format!("task {}", short_id(id)),
                }
            } else {
                format!("task {}", clip_chars(task, 16))
            };
            let mut parts = Vec::new();
            if let Some(state) = arguments.get("state").and_then(Value::as_str) {
                parts.push(format!("state={state}"));
            }
            if let Some(reason) = string_argument(arguments, "reason") {
                parts.push(format!("reason=\"{}\"", clip_chars(reason, 60)));
            }
            if let Some(title) = string_argument(arguments, "title") {
                parts.push(format!("title=\"{}\"", clip_chars(title, 60)));
            }
            if let Some(assignee) = short_argument_id(arguments, "assignee") {
                parts.push(format!("assignee={assignee}"));
            }
            let params = parts.join(" ");
            (object, params)
        }
        neha_loop::tools::CANVAS_EDIT => {
            let revision = arguments
                .get("expected_revision")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let new_text = arguments
                .get("new_text")
                .and_then(Value::as_str)
                .unwrap_or("");
            let old_text = arguments.get("old_text").and_then(Value::as_str);
            let edit = match old_text {
                Some(old) => format!(
                    "replace \"{}\" with \"{}\"",
                    clip_chars(old, 40),
                    clip_chars(new_text, 40)
                ),
                None if new_text.is_empty() => "clear Canvas".to_owned(),
                None => format!("write \"{}\"", clip_chars(new_text, 60)),
            };
            ("Canvas".to_owned(), format!("rev={revision} {edit}"))
        }
        _ => (call.tool.clone(), String::new()),
    };
    let summary = if params.is_empty() {
        format!("{visibility}: {} {object}", call.tool)
    } else {
        format!("{visibility}: {} {object} {params}", call.tool)
    };
    Ok(clip_summary(&sanitize_text(&summary)))
}

fn count_users(members: &[neha_record::state::GroupMemberView]) -> usize {
    members
        .iter()
        .filter(|member| matches!(member.member, GroupMemberRef::User { .. }))
        .count()
}

fn short_id(id: Id) -> String {
    id.to_string().chars().take(8).collect()
}

fn string_argument<'a>(arguments: &'a Value, key: &str) -> Option<&'a str> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn short_argument_id(arguments: &Value, key: &str) -> Option<String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .and_then(|raw| raw.parse::<Id>().ok())
        .map(short_id)
}

fn preview_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_owned()
}

fn clip_chars(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}
