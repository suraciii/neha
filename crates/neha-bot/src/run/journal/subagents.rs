//! Subagent tool calls of one Run.
//!
//! Spawns, continues, lists, and stops Subagent lanes under the Run's Board
//! Task claim, and names the deterministic identities each call creates.

use neha::computer::ToolOutput;
use neha::id::Id;
use neha::record::{EventDraft, EventKind};
use neha_loop::{LoopError, RecordedCall as LoopCall};
use neha_record::store::AppendRequest;
use serde_json::json;

use super::answers::{
    QueuedSubagent, queued_subagent, select_subagent_record, subagent_catalog_answer,
    subagent_latest_run,
};
use super::approval_card::unattended_expired_wait_refusal;
use super::recorder::RunRecorder;

/// The refusal one Run reads when its Board Task claim no longer owns it.
const NO_TASK_CLAIM: &str =
    "This Run no longer owns its Board Task, so it cannot start a Subagent.";

/// The refusal one Run reads when it acts on a Subagent lane that belongs to
/// another claim of its Thread.
const NOT_YOUR_LANE: &str = "This Subagent does not belong to the Run's Board Task claim.";

/// Whether a parent Run carries watched human attendance that its derived
/// Subagent turns may inherit.
fn parent_is_attended(
    state: &neha_record::state::State,
    run: &neha_record::state::RunView,
) -> bool {
    match run.origin {
        neha::record::RunOrigin::User => state.attended_runs.contains(&run.id),
        neha::record::RunOrigin::BoardTask => true,
        neha::record::RunOrigin::Subagent | neha::record::RunOrigin::SubagentDelivery => {
            run.origin_attended
        }
        neha::record::RunOrigin::Automation | neha::record::RunOrigin::ProcessEvent => false,
    }
}

/// Returns the Schedule Automation lineage a parent Run may pass to a
/// derived Subagent turn. A Watcher, quiet check, or mismatched work never
/// qualifies.
fn schedule_origin_automation(
    state: &neha_record::state::State,
    run: &neha_record::state::RunView,
) -> Option<Id> {
    let id = run.origin_automation.or_else(|| {
        (run.origin == neha::record::RunOrigin::Automation && !run.quiet)
            .then_some(run.automation)
            .flatten()
    })?;
    state
        .automation
        .get(&id)
        .is_some_and(|work| {
            matches!(work.trigger, neha::record::AutomationTrigger::Schedule(_))
                && work.bot == run.bot
                && work.conversation == run.chat
        })
        .then_some(id)
}

impl RunRecorder<'_, '_> {
    /// Spawns one Subagent and returns the answer the Model reads.
    pub(super) async fn spawn_subagent(
        &mut self,
        step: u32,
        call: &LoopCall,
        title: &str,
        prompt: &str,
    ) -> Result<ToolOutput, LoopError> {
        let parent = self.log.run;
        let child_run = subagent_run_id(parent, step, &call.call);
        let subagent = subagent_id(parent, step, &call.call);
        let (chat, thread) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&parent)
                .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
            if run.subagent.is_some() {
                return Ok(ToolOutput::full(
                    "A Subagent cannot spawn another Subagent.".to_owned(),
                ));
            }
            if run.origin == neha::record::RunOrigin::ProcessEvent {
                return Ok(ToolOutput::full(
                    "A background process wake cannot spawn a Subagent.".to_owned(),
                ));
            }
            (run.chat, state.run_thread(run))
        };
        let task = self
            .log
            .store()
            .reader()
            .task_for_thread(chat, thread)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let (chat, bot, message, session_time_zone, locale, origin_automation) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&parent)
                .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
            if run.subagent.is_some() {
                return Ok(ToolOutput::full(
                    "A Subagent cannot spawn another Subagent.".to_owned(),
                ));
            }
            if run.origin == neha::record::RunOrigin::ProcessEvent {
                return Ok(ToolOutput::full(
                    "A background process wake cannot spawn a Subagent.".to_owned(),
                ));
            }
            // A Task's Run spawns Subagents only while it still carries the
            // Task's claim: a released or failed Task has no lane left to
            // deliver into, and an ordinary Run of the Thread may not derive
            // while a Task is bound.
            if !state.may_derive_subagent_for_task(run, task.as_ref()) {
                return Ok(ToolOutput::full(NO_TASK_CLAIM.to_owned()));
            }
            if let Some(child) = state.runs.get(&child_run) {
                return Ok(ToolOutput::full(
                    json!({"subagent": child.subagent, "status": child.status}).to_string(),
                ));
            }
            let origin_automation = schedule_origin_automation(&state, run);
            (
                run.chat,
                run.bot,
                run.message,
                run.session_time_zone.clone(),
                run.locale.clone(),
                origin_automation,
            )
        };
        if let Some(child) = self
            .log
            .store()
            .reader()
            .run_by_id(child_run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
        {
            return Ok(ToolOutput::full(
                json!({"subagent": child.subagent, "status": child.status}).to_string(),
            ));
        }
        if let Some(refusal) = unattended_expired_wait_refusal(&self.log).await? {
            return Ok(ToolOutput::full(refusal));
        }
        let data = queued_subagent(QueuedSubagent {
            run: child_run,
            chat,
            bot,
            message,
            session_time_zone,
            locale,
            subagent,
            title: title.to_owned(),
            parent,
            origin_automation,
            input: prompt.to_owned(),
        });
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;
        let answer = json!({"subagent": subagent, "status": "queued"}).to_string();
        let answer_draft = self.subagent_answer_draft(step, &call.call, &answer)?;
        self.log
            .deps
            .plane
            .runs
            .note_subagent_batch(child_run, parent, self.log.bot, step);
        let recorded = match self
            .log
            .append_subagent(
                parent,
                None,
                vec![self.log.bot_draft(EventKind::RunQueued, data), answer_draft],
            )
            .await
        {
            Ok(recorded) => recorded,
            Err(error) => {
                self.log.deps.plane.runs.forget_subagent_batch(child_run);
                return Err(error);
            }
        };
        if !recorded {
            // The claim moved while the drafts were built. The tool call is
            // answered with a refusal instead of starting an orphan lane.
            self.log.deps.plane.runs.forget_subagent_batch(child_run);
            return Ok(ToolOutput::full(NO_TASK_CLAIM.to_owned()));
        }
        self.log
            .deps
            .plane
            .runs
            .enqueue_deps(self.log.deps, self.log.bot);

        Ok(ToolOutput::full(answer))
    }

    /// Builds the event that records one Subagent call's exact answer.
    fn subagent_answer_draft(
        &self,
        step: u32,
        call: &str,
        answer: &str,
    ) -> Result<EventDraft, LoopError> {
        let data = neha::record::SubagentAnswered {
            run: self.log.run,
            step,
            call: call.to_owned(),
            answer: answer.to_owned(),
        };
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;
        Ok(self.log.bot_draft(EventKind::SubagentAnswered, data))
    }

    /// Records the exact answer of one Subagent tool call.
    pub(super) async fn record_subagent_answer(
        &mut self,
        step: u32,
        call: &str,
        answer: &str,
    ) -> Result<(), LoopError> {
        let data = neha::record::SubagentAnswered {
            run: self.log.run,
            step,
            call: call.to_owned(),
            answer: answer.to_owned(),
        };
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;
        self.log
            .append(vec![self.log.bot_draft(EventKind::SubagentAnswered, data)])
            .await
    }

    /// Continues one Subagent with a follow-up request.
    pub(super) async fn send_subagent(
        &mut self,
        step: u32,
        call: &LoopCall,
        subagent: Id,
        message: &str,
    ) -> Result<ToolOutput, LoopError> {
        let parent = self.log.run;
        let child_run = subagent_run_id(parent, step, &call.call);
        let (chat, run_thread) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&parent)
                .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
            if run.subagent.is_some() {
                return Ok(ToolOutput::full(
                    "A Subagent cannot send to another Subagent.".to_owned(),
                ));
            }
            if run.origin == neha::record::RunOrigin::ProcessEvent {
                return Ok(ToolOutput::full(
                    "A background process wake cannot send to a Subagent.".to_owned(),
                ));
            }
            (run.chat, state.run_thread(run))
        };
        let task = self
            .log
            .store()
            .reader()
            .task_for_thread(chat, run_thread)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let (
            chat,
            bot,
            acting,
            thread,
            parent_message,
            parent_attended,
            parent_time_zone,
            parent_locale,
            origin_automation,
        ) = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&parent)
                .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
            if run.subagent.is_some() {
                return Ok(ToolOutput::full(
                    "A Subagent cannot send to another Subagent.".to_owned(),
                ));
            }
            if run.origin == neha::record::RunOrigin::ProcessEvent {
                return Ok(ToolOutput::full(
                    "A background process wake cannot send to a Subagent.".to_owned(),
                ));
            }
            if !state.may_derive_subagent_for_task(run, task.as_ref()) {
                return Ok(ToolOutput::full(NO_TASK_CLAIM.to_owned()));
            }
            if let Some(existing) = state.runs.get(&child_run) {
                return Ok(ToolOutput::full(
                    json!({"subagent": subagent, "status": existing.status}).to_string(),
                ));
            }
            let origin_automation = schedule_origin_automation(&state, run);
            (
                run.chat,
                run.bot,
                run.acting,
                state.run_thread_id(run),
                run.message,
                parent_is_attended(&state, run),
                run.session_time_zone.clone(),
                run.locale.clone(),
                origin_automation,
            )
        };
        if let Some(existing) = self
            .log
            .store()
            .reader()
            .run_by_id(child_run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
        {
            return Ok(ToolOutput::full(
                json!({"subagent": subagent, "status": existing.status}).to_string(),
            ));
        }
        if let Some(refusal) = unattended_expired_wait_refusal(&self.log).await? {
            return Ok(ToolOutput::full(refusal));
        }
        let latest = {
            let projected = self
                .log
                .store()
                .reader()
                .subagent_runs(neha_record::store::read::SubagentQuery {
                    chat: Some(chat),
                    bot: Some(bot),
                    acting: Some(acting),
                    subagent: Some(subagent),
                    thread: Some(thread),
                    limit: Some(1),
                    active_only: false,
                })
                .await
                .map_err(|error| LoopError::Record(error.to_string()))?
                .runs
                .into_iter()
                .max_by_key(|run| run.seq);
            match projected {
                Some(meta) => {
                    let hot = self
                        .log
                        .state()
                        .read()
                        .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?
                        .runs
                        .get(&meta.id)
                        .cloned();
                    match hot {
                        Some(run) => Some(run),
                        None => self
                            .log
                            .store()
                            .reader()
                            .run_by_id(meta.id)
                            .await
                            .map_err(|error| LoopError::Record(error.to_string()))?,
                    }
                }
                None => {
                    let state =
                        self.log.state().read().map_err(|_| {
                            LoopError::Record("the Space state is locked".to_owned())
                        })?;
                    subagent_latest_run(&state, bot, chat, acting, parent, subagent)
                }
            }
        };
        let Some(latest) = latest else {
            return Ok(ToolOutput::full(
                "No such Subagent belongs to this Conversation.".to_owned(),
            ));
        };
        // Only an attended parent may keep the Subagent's existing anchor
        // Message: an unattended parent (Watcher, Schedule, or Bot handoff)
        // must anchor on its own Message so its delivery never inherits an
        // earlier User Message as proof of watched attendance.
        let (anchor, title, session_time_zone) = (
            if parent_attended {
                latest.message
            } else {
                parent_message
            },
            latest
                .subagent_title
                .clone()
                .unwrap_or_else(|| "Subagent".to_owned()),
            latest.session_time_zone.clone().or(parent_time_zone),
        );
        let data = queued_subagent(QueuedSubagent {
            run: child_run,
            chat,
            bot,
            message: anchor,
            session_time_zone,
            locale: parent_locale,
            subagent,
            title,
            parent,
            origin_automation,
            input: message.to_owned(),
        });
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;
        let answer = json!({"subagent": subagent, "status": "queued"}).to_string();
        let answer_draft = self.subagent_answer_draft(step, &call.call, &answer)?;
        self.log
            .deps
            .plane
            .runs
            .note_subagent_batch(child_run, parent, self.log.bot, step);
        let recorded = match self
            .log
            .append_subagent(
                parent,
                Some(subagent),
                vec![self.log.bot_draft(EventKind::RunQueued, data), answer_draft],
            )
            .await
        {
            Ok(recorded) => recorded,
            Err(error) => {
                self.log.deps.plane.runs.forget_subagent_batch(child_run);
                return Err(error);
            }
        };
        if !recorded {
            // The claim moved while the drafts were built. The tool call is
            // answered with a refusal instead of starting an orphan lane.
            self.log.deps.plane.runs.forget_subagent_batch(child_run);
            return Ok(ToolOutput::full(NO_TASK_CLAIM.to_owned()));
        }
        self.log
            .deps
            .plane
            .runs
            .enqueue_deps(self.log.deps, self.log.bot);

        Ok(ToolOutput::full(answer))
    }

    /// Lists the Conversation's Subagents, or reads one in detail.
    pub(super) async fn list_subagents(
        &mut self,
        one: Option<Id>,
    ) -> Result<ToolOutput, LoopError> {
        let reader = self.log.store().reader();
        let parent = reader
            .run_identity(self.log.run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
            .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
        let batch = reader
            .subagent_runs(neha_record::store::read::SubagentQuery {
                chat: Some(self.log.chat),
                bot: Some(self.log.bot),
                acting: Some(self.log.acting),
                thread: Some(parent.thread),
                ..Default::default()
            })
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        // A detail read answers with the Subagent's output or error. It taints
        // the Run only while that child's durable flag says it read external
        // text; a plain list, or a clean child, taints nothing. The answer
        // carries the same flag, so a replay rebuilds the decision.
        if let Some(id) = one {
            let runs = batch
                .runs
                .iter()
                .filter(|run| run.subagent == id)
                .collect::<Vec<_>>();
            if select_subagent_record(&runs).is_some_and(|child| child.tainted != Some(false)) {
                self.tainted = true;
            }
            if select_subagent_record(&runs)
                .is_some_and(|child| child.external_taint != Some(false))
            {
                self.external_taint = true;
            }
        }
        Ok(ToolOutput::full(subagent_catalog_answer(&batch.runs, one)))
    }

    /// Stops one Subagent's latest Run.
    pub(super) async fn stop_subagent(
        &mut self,
        step: u32,
        call: &LoopCall,
        subagent: Id,
    ) -> Result<ToolOutput, LoopError> {
        let reader = self.log.store().reader();
        let parent = reader
            .run_identity(self.log.run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?
            .ok_or_else(|| LoopError::Record("the parent run is gone".to_owned()))?;
        if parent.subagent.is_some() {
            return Ok(ToolOutput::full(
                "A Subagent cannot stop another Subagent.".to_owned(),
            ));
        }
        let bot = parent.bot;
        let _gate = self.log.runs().gate(bot).await;
        let batch = reader
            .subagent_runs(neha_record::store::read::SubagentQuery {
                chat: Some(parent.chat),
                bot: Some(bot),
                acting: Some(parent.acting),
                subagent: Some(subagent),
                thread: Some(parent.thread),
                active_only: true,
                ..Default::default()
            })
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        let latest = if let Some(latest) = batch.runs.iter().max_by_key(|run| run.seq) {
            latest.clone()
        } else {
            let latest = reader
                .subagent_runs(neha_record::store::read::SubagentQuery {
                    chat: Some(parent.chat),
                    bot: Some(bot),
                    acting: Some(parent.acting),
                    subagent: Some(subagent),
                    thread: Some(parent.thread),
                    limit: Some(1),
                    ..Default::default()
                })
                .await
                .map_err(|error| LoopError::Record(error.to_string()))?;
            let Some(latest) = latest.runs.into_iter().next() else {
                return Ok(ToolOutput::full(
                    "No such Subagent belongs to this Conversation.".to_owned(),
                ));
            };
            latest
        };
        let active_ids = batch.runs.iter().map(|run| run.id).collect::<Vec<_>>();
        // Each target is checked against the caller's own claim: a Task's
        // child answers only to the Task's claim, and an ordinary lane never
        // to a Task's Run.
        if !self.log.may_stop_lanes(&active_ids).await? {
            return Ok(ToolOutput::full(NOT_YOUR_LANE.to_owned()));
        }
        let pending_approvals = crate::run::drafts::load_pending_approvals_for_runs(
            &reader,
            self.log.state(),
            &active_ids,
        )
        .await
        .map_err(|error| LoopError::Record(error.to_string()))?;
        let stopped = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let runs = active_ids
                .iter()
                .filter_map(|id| state.runs.get(id))
                .cloned()
                .collect::<Vec<_>>();
            crate::run::drafts::stop_drafts_with(
                &state,
                subagent,
                bot,
                parent.chat,
                parent.acting,
                &runs,
                &pending_approvals,
            )
        };
        let Some(stopped) = stopped else {
            return Ok(ToolOutput::full(
                json!({"subagent": subagent, "status": latest.status}).to_string(),
            ));
        };
        let answer = stopped.answer.clone();
        let runs = stopped.runs;
        let mut drafts = stopped.drafts;
        drafts.push(self.subagent_answer_draft(step, &call.call, &answer)?);
        let command = Id::new();
        self.log
            .record_locked(AppendRequest::new(
                command,
                format!("run.record:{command}"),
                drafts,
            ))
            .await?;
        // The end is recorded: signal each stopped Run's execution, so the
        // Model request or Action it waits on stops instead of holding its
        // lane until it ends on its own.
        for run in runs {
            self.log.runs().cancel_run(run);
            self.log.runs().note_subagent_settled(run);
            self.log.runs().release_first_use_for_run(run);
        }
        self.log
            .deps
            .plane
            .runs
            .wake_queued_subagents(self.log.deps, bot, None);
        Ok(ToolOutput::full(answer))
    }
}

/// The deterministic Run a parent tool call creates for one Subagent.
pub fn subagent_run_id(parent: Id, step: u32, call: &str) -> Id {
    Id::from_deterministic(
        0,
        &[
            b"subagent-run",
            parent.as_uuid().as_bytes(),
            &step.to_be_bytes(),
            call.as_bytes(),
        ],
    )
}

/// The deterministic identity of the Subagent one parent tool call creates.
pub fn subagent_id(parent: Id, step: u32, call: &str) -> Id {
    Id::from_deterministic(
        0,
        &[
            b"subagent",
            parent.as_uuid().as_bytes(),
            &step.to_be_bytes(),
            call.as_bytes(),
        ],
    )
}
