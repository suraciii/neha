//! Single authoritative owner of Run wait, resume, and expiry rules.
//!
//! A Run waits on at most one request at a time: an Approval, a Question, a
//! Credential request, or a screen control/takeover wait. Every wait transition
//! executes [`transition`] against [`RunView`] through [`WaitSlots`].
//!
//! A saved Credential request whose tool result (`neha.vault.answered`) has not
//! landed yet is tracked separately as [`PendingVaultAnswer`] rather than as an
//! [`ActiveWait`]: `VaultSaved` returns the Run to `Running`, and a screen wait
//! (`RunWaiting`) may overlap before `VaultAnswered` clears that request.

use std::time::Duration;

use neha::id::Id;
use neha::record::{
    Author, ControlAnswer, Event, EventDraft, EventKind, RunOrigin, RunResumeReason, RunStatus,
    RunWaitReason, TaskState,
};
use neha::time::Timestamp;

use super::{
    AFTER_CONTROL_NOTE, ApprovalView, CONTROL_REQUEST_DECLINED_NOTE, ColdAccess, ColdStore,
    RunView, RunWaitView, State, StateCollections, TaskChain, TaskView, VaultRequestView,
};

/// The one active wait a Run is parked on, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveWait {
    /// Waiting for an Approval decision or expiry.
    Approval(Id),
    /// Waiting for a Question answer, skip, or expiry.
    Question(Id),
    /// Waiting for a Credential request save, decline, or expiry.
    VaultRequest(Id),
    /// Waiting for screen control or a Control request answer (or carrying a
    /// declined takeover until `RunResumed` closes it).
    Screen(RunWaitView),
}

impl ActiveWait {
    /// Returns the stable category name of this wait, for logs and guards.
    ///
    /// Both a control request and an accepted wait for control are `control`:
    /// voice may not decide either on the listener's behalf.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Approval(_) => "approval",
            Self::Question(_) => "question",
            Self::VaultRequest(_) => "credential",
            Self::Screen(_) => "control",
        }
    }
}

/// A saved Credential request whose Run has resumed (`Running`) and whose
/// `neha.vault.answered` tool result has not yet been recorded.
///
/// Kept separate from [`ActiveWait`] so a later wait (such as `RunWaiting`)
/// can overlap between `VaultSaved` and `VaultAnswered` without losing the
/// request identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingVaultAnswer {
    pub request: Id,
    pub step: u32,
    pub call: String,
}

/// Wait-slot surface implemented by [`RunView`].
///
/// Keeping [`RunView`]'s existing wire-serialized fields untouched preserves
/// exact `RunView` JSON, TypeScript wire types, snapshots, and `runs`
/// layout while executing one authoritative transition function.
pub trait WaitSlots {
    fn status(&self) -> RunStatus;
    fn set_status(&mut self, status: RunStatus);

    fn active_wait(&self) -> Option<ActiveWait>;
    fn set_active_wait(&mut self, wait: Option<ActiveWait>);

    fn set_pending_vault_answer(&mut self, pending: Option<PendingVaultAnswer>);
    fn clear_pending_vault_answer_by_request(&mut self, request: Id);
    fn clear_pending_vault_answer_by_call(&mut self, request: Option<Id>, step: u32, call: &str);
    fn clear_all_waits(&mut self);
}

impl WaitSlots for RunView {
    fn status(&self) -> RunStatus {
        self.status
    }

    fn set_status(&mut self, status: RunStatus) {
        self.status = status;
    }

    fn active_wait(&self) -> Option<ActiveWait> {
        if let Some(id) = self.approval {
            Some(ActiveWait::Approval(id))
        } else if let Some(id) = self.question {
            Some(ActiveWait::Question(id))
        } else if let Some(wait) = &self.waiting {
            Some(ActiveWait::Screen(wait.clone()))
        } else if self.status == RunStatus::Waiting
            && let Some(id) = self.vault_request
        {
            Some(ActiveWait::VaultRequest(id))
        } else {
            None
        }
    }

    fn set_active_wait(&mut self, wait: Option<ActiveWait>) {
        match wait {
            Some(ActiveWait::Approval(id)) => {
                self.approval = Some(id);
                self.question = None;
                self.waiting = None;
            }
            Some(ActiveWait::Question(id)) => {
                self.approval = None;
                self.question = Some(id);
                self.waiting = None;
            }
            Some(ActiveWait::VaultRequest(id)) => {
                self.approval = None;
                self.question = None;
                self.waiting = None;
                self.vault_request = Some(id);
            }
            Some(ActiveWait::Screen(wait)) => {
                self.approval = None;
                self.question = None;
                self.waiting = Some(wait);
            }
            None => {
                // `self.vault_request` is intentionally preserved here:
                // `VaultSaved` clears the active wait while retaining the
                // pending-answer request id until `VaultAnswered` clears it.
                self.approval = None;
                self.question = None;
                self.waiting = None;
            }
        }
    }

    fn set_pending_vault_answer(&mut self, pending: Option<PendingVaultAnswer>) {
        self.vault_request = pending.map(|pending| pending.request);
    }

    fn clear_pending_vault_answer_by_request(&mut self, request: Id) {
        if self.vault_request == Some(request) {
            self.vault_request = None;
        }
    }

    fn clear_pending_vault_answer_by_call(&mut self, request: Option<Id>, _step: u32, _call: &str) {
        if let Some(id) = request
            && self.vault_request == Some(id)
        {
            self.vault_request = None;
        }
    }

    fn clear_all_waits(&mut self) {
        self.approval = None;
        self.vault_request = None;
        self.question = None;
        self.waiting = None;
    }
}

/// Returns every active wait of a Conversation's Runs, in record order.
///
/// Each Run waits on at most one request at a time, so the list names one
/// `(run, wait)` per waiting Run. Only active Runs count: a terminal Run's
/// wait slots are cleared when it finishes, and a stale slot on an inactive
/// Run is not a wait anyone can answer. Subagent Runs carry the same Chat and
/// are included, matching the Chat's all-active-Runs read.
///
/// This is the one authority for voice safety: the delegation guard blocks on
/// a non-Question wait, smalltalk records nothing while any wait is open, and
/// the voice wait projection renders every wait it returns.
#[must_use]
pub fn active_waits_for_chat<S: StateCollections>(state: &S, chat: Id) -> Vec<(Id, ActiveWait)> {
    let mut runs: Vec<&RunView> = state
        .runs()
        .filter(|run| run.chat == chat && run.status.is_active())
        .collect();
    runs.sort_by_key(|run| run.seq);
    runs.into_iter()
        .filter_map(|run| run.active_wait().map(|wait| (run.id, wait)))
        .collect()
}

/// Every wait-lifecycle transition applied to a Run's wait slots.
pub enum WaitTransition<'a> {
    /// `neha.approval.requested`: park a `Queued | Running` Run on an Approval.
    EnterApproval(Id),
    /// `neha.approval.decided`: clear a matching Approval slot; resume (or
    /// revive a terminal Run) when `allow == true`, or hold the denied
    /// half-state (`status` unchanged) when `allow == false`.
    DecideApproval { approval: Id, allow: bool },
    /// `neha.approval.expired`: expire an actively waited Approval and resume.
    ExpireApproval(Id),
    /// `neha.question.requested`: park a `Queued | Running` Run on a Question.
    EnterQuestion(Id),
    /// `neha.question.decided`: settle an actively waited Question and resume.
    DecideQuestion(Id),
    /// `neha.question.expired`: expire an actively waited Question and resume.
    ExpireQuestion(Id),
    /// `neha.vault.requested`: park a `Queued | Running` Run on a Credential request.
    EnterVaultRequest {
        request: Id,
        step: u32,
        call: String,
    },
    /// `neha.vault.saved` (answering a request): exit the active Credential wait
    /// and resume (or revive a terminal Run), keeping the pending Vault answer
    /// populated until `VaultAnswered`.
    SaveVault(Id),
    /// `neha.vault.declined`: clear the Credential wait and pending answer and
    /// resume the Run; the Bot's answer event follows on the next loop turn.
    /// A record written before the graceful decline writes its
    /// `RunFinished(Failed)` on top of the resumed Run.
    DeclineVault(Id),
    /// `neha.vault.answered`: clear a matching pending Vault answer without
    /// altering `status` or any overlapping active wait.
    AnswerVault {
        request: Option<Id>,
        step: u32,
        call: &'a str,
    },
    /// `neha.vault.expired`: expire an actively waited Credential request and resume.
    ExpireCredential(Id),
    /// `neha.run.waiting`: enter a screen wait (`answer: None`) on a `Running`
    /// Run, or record the User's answer to an active takeover wait.
    ScreenWait {
        reason: RunWaitReason,
        text: Option<String>,
        answer: Option<ControlAnswer>,
        request: Option<Id>,
        computer: Option<Id>,
    },
    /// `neha.run.resumed`: close a matching screen wait and return to `Running`.
    ScreenResume(RunResumeReason),
    /// `neha.run.finished`: move to a terminal status and clear every wait slot.
    Finish(RunStatus),
}

/// Returns whether a Run's status permits entering a request wait
/// (`ApprovalRequested`, `QuestionRequested`, or `VaultRequested`).
#[must_use]
pub const fn can_enter_request_status(status: RunStatus) -> bool {
    matches!(status, RunStatus::Queued | RunStatus::Running)
}

/// Executes one authoritative Run wait-state transition.
///
/// Validation runs completely before any slot mutates so a rejected event
/// leaves `slots` unchanged.
pub fn transition<W: WaitSlots>(slots: &mut W, event: WaitTransition<'_>) -> Result<(), String> {
    match event {
        WaitTransition::EnterApproval(approval) => {
            if !can_enter_request_status(slots.status()) || slots.active_wait().is_some() {
                return Err("an approval must belong to a working run".to_owned());
            }
            slots.set_status(RunStatus::Waiting);
            slots.set_active_wait(Some(ActiveWait::Approval(approval)));
        }
        WaitTransition::DecideApproval { approval, allow } => {
            // Late revival: an undecided Approval may still be decided after a
            // terminal status, reviving to Running when allowed. A denial
            // resumes a live Run without the action, but never revives one
            // that already ended.
            let terminal = slots.status().is_terminal();
            if slots.active_wait() == Some(ActiveWait::Approval(approval)) {
                slots.set_active_wait(None);
            }
            if allow || !terminal {
                slots.set_status(RunStatus::Running);
            }
        }
        WaitTransition::ExpireApproval(approval) => {
            if slots.status() != RunStatus::Waiting
                || slots.active_wait() != Some(ActiveWait::Approval(approval))
            {
                return Err("an approval expires only while its run waits for it".to_owned());
            }
            slots.set_active_wait(None);
            slots.set_status(RunStatus::Running);
        }
        WaitTransition::EnterQuestion(question) => {
            if !can_enter_request_status(slots.status()) || slots.active_wait().is_some() {
                return Err("a Question belongs to a working run".to_owned());
            }
            slots.set_status(RunStatus::Waiting);
            slots.set_active_wait(Some(ActiveWait::Question(question)));
        }
        WaitTransition::DecideQuestion(question) => {
            if slots.status() != RunStatus::Waiting
                || slots.active_wait() != Some(ActiveWait::Question(question))
            {
                return Err("a Question is decided only while its run waits for it".to_owned());
            }
            slots.set_active_wait(None);
            slots.set_status(RunStatus::Running);
        }
        WaitTransition::ExpireQuestion(question) => {
            if slots.status() != RunStatus::Waiting
                || slots.active_wait() != Some(ActiveWait::Question(question))
            {
                return Err("a Question expires only while its run waits for it".to_owned());
            }
            slots.set_active_wait(None);
            slots.set_status(RunStatus::Running);
        }
        WaitTransition::EnterVaultRequest {
            request,
            step,
            call,
        } => {
            if !can_enter_request_status(slots.status()) || slots.active_wait().is_some() {
                return Err("a Vault request belongs to a working run".to_owned());
            }
            slots.set_status(RunStatus::Waiting);
            slots.set_active_wait(Some(ActiveWait::VaultRequest(request)));
            slots.set_pending_vault_answer(Some(PendingVaultAnswer {
                request,
                step,
                call,
            }));
        }
        WaitTransition::SaveVault(request) => {
            // Late revival: a pending Vault request may be saved after the Run
            // reached a terminal state, reviving to Running. When active, the
            // active wait clears while `pending_vault_answer` stays populated
            // until `VaultAnswered`.
            if slots.active_wait() == Some(ActiveWait::VaultRequest(request)) {
                slots.set_active_wait(None);
            }
            slots.set_status(RunStatus::Running);
        }
        WaitTransition::DeclineVault(request) => {
            if slots.active_wait() == Some(ActiveWait::VaultRequest(request)) {
                slots.set_active_wait(None);
            }
            slots.clear_pending_vault_answer_by_request(request);
            slots.set_status(RunStatus::Running);
        }
        WaitTransition::AnswerVault {
            request,
            step,
            call,
        } => {
            slots.clear_pending_vault_answer_by_call(request, step, call);
        }
        WaitTransition::ExpireCredential(request) => {
            if slots.status() != RunStatus::Waiting
                || slots.active_wait() != Some(ActiveWait::VaultRequest(request))
            {
                return Err(
                    "a credential request expires only while its run waits for it".to_owned(),
                );
            }
            slots.set_active_wait(None);
            slots.clear_pending_vault_answer_by_request(request);
            slots.set_status(RunStatus::Running);
        }
        WaitTransition::ScreenWait {
            reason,
            text,
            answer,
            request,
            computer,
        } => match answer {
            None => {
                if slots.status() != RunStatus::Running || slots.active_wait().is_some() {
                    return Err("a working run stands aside once".to_owned());
                }
                slots.set_active_wait(Some(ActiveWait::Screen(RunWaitView {
                    reason,
                    text,
                    answer: None,
                    request,
                    computer,
                })));
                slots.set_status(RunStatus::Waiting);
            }
            Some(ControlAnswer::NotNow) => {
                let Some(ActiveWait::Screen(mut waiting)) = slots.active_wait() else {
                    return Err("a declined control request answers a request".to_owned());
                };
                if waiting.reason != RunWaitReason::ControlRequest
                    || waiting.answer == Some(ControlAnswer::NotNow)
                {
                    return Err("only an answered control request is declined".to_owned());
                }
                if waiting.request != request {
                    return Err("a decline answers the request it names".to_owned());
                }
                waiting.answer = Some(ControlAnswer::NotNow);
                slots.set_active_wait(Some(ActiveWait::Screen(waiting)));
                slots.set_status(RunStatus::Running);
            }
            Some(ControlAnswer::TakeControl) => {
                if reason == RunWaitReason::Control {
                    let Some(ActiveWait::Screen(mut waiting)) = slots.active_wait() else {
                        return Err("an accepted control request answers a request".to_owned());
                    };
                    if waiting.reason != RunWaitReason::ControlRequest
                        || waiting.answer == Some(ControlAnswer::NotNow)
                    {
                        return Err(
                            "only an accepted control request becomes a wait for control"
                                .to_owned(),
                        );
                    }
                    if waiting.request != request {
                        return Err("a claim names the request it answers".to_owned());
                    }
                    waiting.reason = RunWaitReason::Control;
                    waiting.text = None;
                    waiting.answer = Some(ControlAnswer::TakeControl);
                    slots.set_active_wait(Some(ActiveWait::Screen(waiting)));
                    slots.set_status(RunStatus::Waiting);
                } else {
                    let Some(ActiveWait::Screen(mut waiting)) = slots.active_wait() else {
                        return Err("an accepted control request answers a request".to_owned());
                    };
                    if waiting.reason != RunWaitReason::ControlRequest || waiting.answer.is_some() {
                        return Err("only an unanswered control request is accepted".to_owned());
                    }
                    if waiting.request != request {
                        return Err("an answer names the request it answers".to_owned());
                    }
                    waiting.answer = Some(ControlAnswer::TakeControl);
                    slots.set_active_wait(Some(ActiveWait::Screen(waiting)));
                    slots.set_status(RunStatus::Waiting);
                }
            }
        },
        WaitTransition::ScreenResume(reason) => {
            let Some(ActiveWait::Screen(waiting)) = slots.active_wait() else {
                return Err("a resumed run stood aside".to_owned());
            };
            let fits = match reason {
                RunResumeReason::Control => {
                    waiting.reason == RunWaitReason::Control && waiting.answer.is_none()
                }
                RunResumeReason::ControlRequestAccepted => {
                    waiting.reason == RunWaitReason::Control
                        && waiting.answer == Some(ControlAnswer::TakeControl)
                }
                RunResumeReason::ControlRequestDeclined => {
                    waiting.reason == RunWaitReason::ControlRequest
                        && waiting.answer == Some(ControlAnswer::NotNow)
                }
            };
            if !fits {
                return Err("a resume names the wait it ends".to_owned());
            }
            slots.set_active_wait(None);
            slots.set_status(RunStatus::Running);
        }
        WaitTransition::Finish(status) => {
            slots.set_status(status);
            slots.clear_all_waits();
        }
    }
    Ok(())
}

/// The settled wait a resumable Run continues from via `prepare_resume`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumableWait {
    /// A saved or expired Credential request whose tool result is not yet recorded.
    VaultRequest(Id),
    /// An answered, skipped, or expired Question in an unfinished step.
    Question(Id),
    /// An allowed or expired Approval whose action has not started and step has
    /// not completed.
    Approval(Id),
}

/// How a Run is ready to continue (or fail) on its Bot's pump.
///
/// `Resumable` and `Recovering` are intentionally distinct: `Resumable` runs
/// continue an in-flight waited tool call through `prepare_resume`, while
/// `Recovering` runs replay an interruption or screen-control resume through
/// `prepare_recovery`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeKind {
    /// Ready to continue a settled Approval, Question, or Credential request.
    Resumable(ResumableWait),
    /// Ready to recover from an interruption or ended screen wait.
    Recovering,
    /// Sitting in the denied-Approval half-state (`status == Waiting`, latest
    /// Approval denied) and ready for `fail_denied_run`.
    Denied,
}

/// Returns the latest settled request wait a `Running` Run can resume from,
/// using SQL-resolved latest Approval and Vault request rows instead of Hot
/// `state.approvals` / `state.vault_requests`.
#[must_use]
pub fn resumable_wait_with(
    state: &State,
    run: &RunView,
    latest_approval: Option<&ApprovalView>,
    vault_requests: &[VaultRequestView],
) -> Option<ResumableWait> {
    if run.status != RunStatus::Running {
        return None;
    }
    let vault = vault_requests
        .iter()
        .filter(|request| {
            request.run == run.id
                && !request.answered
                && (request.saved
                    || request.declined
                    || request.expired
                    || request.granted_entry.is_some())
        })
        .max_by_key(|request| request.seq)
        .map(|request| (request.seq, ResumableWait::VaultRequest(request.request)));
    let question = state
        .resumable_question(run.id)
        .map(|question| (question.seq, ResumableWait::Question(question.question)));
    let approval = latest_approval.and_then(|approval| {
        // A denial resumes the Run like an expired card: its call reads the
        // denied result from the wait skips and the Model continues.
        let answered =
            approval.decided == Some(true) || approval.decided == Some(false) || approval.expired;
        let ready = answered
            && !run
                .actions
                .iter()
                .any(|action| action.id == approval.action)
            && !run.steps.iter().any(|step| step.index == approval.step)
            && (approval.expired
                || approval.decided == Some(false)
                || !state.wait_skips.get(&run.id).is_some_and(|skipped| {
                    skipped
                        .iter()
                        .any(|skip| skip.answers(approval.index, &approval.call))
                }));
        ready.then_some((approval.seq, ResumableWait::Approval(approval.approval)))
    });
    [vault, question, approval]
        .into_iter()
        .flatten()
        .max_by_key(|(seq, _)| *seq)
        .map(|(_, wait)| wait)
}

/// Returns the latest settled request wait a `Running` Run can resume from, if any.
#[must_use]
fn resumable_wait(state: &State, run: &RunView) -> Option<ResumableWait> {
    resumable_wait_with_cold(state, &ColdStore::complete(), run)
}

/// Returns the latest settled request wait a `Running` Run can resume from,
/// consulting a cold snapshot for credential requests.
#[must_use]
pub fn resumable_wait_with_cold<C: ColdAccess>(
    state: &State,
    cold: &C,
    run: &RunView,
) -> Option<ResumableWait> {
    if run.status != RunStatus::Running {
        return None;
    }
    let vault = cold
        .vault_requests()
        .filter(|request| {
            request.run == run.id
                && !request.answered
                && (request.saved
                    || request.expired
                    || request.declined
                    || request.granted_entry.is_some())
        })
        .max_by_key(|request| request.seq)
        .map(|request| (request.seq, ResumableWait::VaultRequest(request.request)));
    let question = state
        .resumable_question(run.id)
        .map(|question| (question.seq, ResumableWait::Question(question.question)));
    let approval = cold.latest_approval(run.id).and_then(|approval| {
        // A denial resumes the Run like an expired card: its call reads the
        // denied result from the wait skips and the Model continues.
        let answered =
            approval.decided == Some(true) || approval.decided == Some(false) || approval.expired;
        let ready = answered
            && !run
                .actions
                .iter()
                .any(|action| action.id == approval.action)
            && !run.steps.iter().any(|step| step.index == approval.step)
            && (approval.expired
                || approval.decided == Some(false)
                || !state.wait_skips.get(&run.id).is_some_and(|skipped| {
                    skipped
                        .iter()
                        .any(|skip| skip.answers(approval.index, &approval.call))
                }));
        ready.then_some((approval.seq, ResumableWait::Approval(approval.approval)))
    });
    [vault, question, approval]
        .into_iter()
        .flatten()
        .max_by_key(|(seq, _)| *seq)
        .map(|(_, wait)| wait)
}

/// Returns whether this Space start (or a screen resume) marked `run` as
/// recovering.
#[must_use]
pub fn is_recovering(state: &State, run: &RunView) -> bool {
    run.status == RunStatus::Running && state.recovered_runs.contains(&run.id)
}

/// Returns whether `run` sits in the denied-Approval half-state awaiting failure,
/// given its SQL-resolved latest Approval.
#[must_use]
pub fn is_denied_with(run: &RunView, latest_approval: Option<&ApprovalView>) -> bool {
    let Some(waiting) = run.approval else {
        return false;
    };
    run.status == RunStatus::Waiting
        && latest_approval
            .is_some_and(|approval| approval.approval == waiting && approval.decided == Some(false))
}

/// Single authoritative classifier for how a Run continues on its Bot's pump,
/// using SQL-resolved latest Approval and Vault request rows instead of Hot
/// `state.approvals` / `state.vault_requests`.
#[must_use]
pub fn classify_resume_with(
    state: &State,
    run: &RunView,
    latest_approval: Option<&ApprovalView>,
    vault_requests: &[VaultRequestView],
) -> Option<ResumeKind> {
    if let Some(wait) = resumable_wait_with(state, run, latest_approval, vault_requests) {
        return Some(ResumeKind::Resumable(wait));
    }
    if is_recovering(state, run) {
        return Some(ResumeKind::Recovering);
    }
    if is_denied_with(run, latest_approval) {
        return Some(ResumeKind::Denied);
    }
    None
}

/// Single authoritative classifier for how a Run continues on its Bot's pump.
///
/// `Resumable` takes precedence over `Recovering`, matching
/// `bot/commands/runs/recovery.rs` dispatch order.
#[must_use]
pub fn classify_resume(state: &State, run: &RunView) -> Option<ResumeKind> {
    if let Some(wait) = resumable_wait(state, run) {
        return Some(ResumeKind::Resumable(wait));
    }
    classify_resume_tail(state, &ColdStore::complete(), run)
}

/// Single authoritative classifier for how a Run continues on its Bot's pump,
/// consulting a cold snapshot for credential requests.
#[must_use]
pub fn classify_resume_with_cold<C: ColdAccess>(
    state: &State,
    cold: &C,
    run: &RunView,
) -> Option<ResumeKind> {
    if let Some(wait) = resumable_wait_with_cold(state, cold, run) {
        return Some(ResumeKind::Resumable(wait));
    }
    classify_resume_tail(state, cold, run)
}

fn classify_resume_tail<C: ColdAccess>(
    state: &State,
    cold: &C,
    run: &RunView,
) -> Option<ResumeKind> {
    if is_recovering(state, run) {
        return Some(ResumeKind::Recovering);
    }
    if is_denied_with(run, cold.latest_approval(run.id)) {
        return Some(ResumeKind::Denied);
    }
    None
}

/// Returns whether `run` is ready to resume from a settled Approval, Question,
/// or Credential request (`ResumeKind::Resumable`), using SQL-resolved rows.
#[must_use]
pub fn is_resumable_with(
    state: &State,
    run: &RunView,
    latest_approval: Option<&ApprovalView>,
    vault_requests: &[VaultRequestView],
) -> bool {
    matches!(
        classify_resume_with(state, run, latest_approval, vault_requests),
        Some(ResumeKind::Resumable(_))
    )
}

/// Returns whether `run` is ready to resume from a settled Approval, Question,
/// or Credential request (`ResumeKind::Resumable`).
#[must_use]
pub fn is_resumable(state: &State, run: &RunView) -> bool {
    matches!(classify_resume(state, run), Some(ResumeKind::Resumable(_)))
}

/// Returns whether `run` may resume from a settled request wait, consulting a
/// cold snapshot for credential requests.
#[must_use]
pub fn is_resumable_with_cold<C: ColdAccess>(state: &State, cold: &C, run: &RunView) -> bool {
    matches!(
        classify_resume_with_cold(state, cold, run),
        Some(ResumeKind::Resumable(_))
    )
}

/// Returns whether `run` is ready to continue on its pump, using SQL-resolved
/// latest Approval and Vault request rows.
#[must_use]
pub fn ready_to_resume_with(
    state: &State,
    run: &RunView,
    latest_approval: Option<&ApprovalView>,
    vault_requests: &[VaultRequestView],
) -> bool {
    matches!(
        classify_resume_with(state, run, latest_approval, vault_requests),
        Some(ResumeKind::Resumable(_) | ResumeKind::Recovering)
    )
}

/// Returns whether `run` is ready to continue on its pump via either
/// `prepare_resume` (`Resumable`) or `prepare_recovery` (`Recovering`).
#[must_use]
pub fn ready_to_resume(state: &State, run: &RunView) -> bool {
    matches!(
        classify_resume(state, run),
        Some(ResumeKind::Resumable(_) | ResumeKind::Recovering)
    )
}

/// Returns whether `run` is ready to continue on its pump, consulting a cold
/// snapshot for credential requests.
#[must_use]
pub fn ready_to_resume_with_cold<C: ColdAccess>(state: &State, cold: &C, run: &RunView) -> bool {
    matches!(
        classify_resume_with_cold(state, cold, run),
        Some(ResumeKind::Resumable(_) | ResumeKind::Recovering)
    )
}

/// Why a screen wait ends at Space startup, and the sentence its first request
/// reads.
///
/// Control is live process state, so a wait for control ends when the previous
/// Space process exits; a declined takeover resumes with its declined note. An
/// unanswered or accepted-but-unclaimed takeover request stays waiting.
#[must_use]
pub fn startup_screen_resume(run: &RunView) -> Option<(RunResumeReason, &'static str)> {
    let waiting = run.waiting.as_ref()?;
    match waiting.reason {
        RunWaitReason::Control => Some((
            if waiting.answer == Some(ControlAnswer::TakeControl) {
                RunResumeReason::ControlRequestAccepted
            } else {
                RunResumeReason::Control
            },
            AFTER_CONTROL_NOTE,
        )),
        RunWaitReason::ControlRequest => {
            (waiting.answer == Some(ControlAnswer::NotNow)).then_some((
                RunResumeReason::ControlRequestDeclined,
                CONTROL_REQUEST_DECLINED_NOTE,
            ))
        }
    }
}

/// Returns whether a Run left unfinished by a prior Space process needs startup
/// recovery, using SQL-resolved latest Approval and Vault request rows.
#[must_use]
pub fn needs_startup_recovery_with(
    state: &State,
    run: &RunView,
    latest_approval: Option<&ApprovalView>,
    vault_requests: &[VaultRequestView],
) -> bool {
    !is_resumable_with(state, run, latest_approval, vault_requests)
        && (run.status == RunStatus::Running || startup_screen_resume(run).is_some())
}

/// Returns whether a Run left unfinished by a prior Space process needs
/// startup recovery, consulting a cold snapshot for settled waits.
#[must_use]
pub fn needs_startup_recovery_with_cold<C: ColdAccess>(
    state: &State,
    cold: &C,
    run: &RunView,
) -> bool {
    !is_resumable_with_cold(state, cold, run)
        && (run.status == RunStatus::Running || startup_screen_resume(run).is_some())
}

/// Every waiting request kind that can carry an unattended expiry deadline.
///
/// Unifies the expiry scheduler and [`super::WakeupState`] behind one
/// exhaustive enum so no caller duplicates the 3-way dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ExpirableWait {
    /// A pending Approval card.
    Approval(Id),
    /// A pending Credential request card.
    Credential(Id),
    /// A pending Question card.
    Question(Id),
}

/// Projection metadata for one expirable waiting request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExpirableWaitMeta {
    pub wait: ExpirableWait,
    pub run: Id,
    pub bot: Id,
    pub acting: Id,
    pub expires_at: Option<Timestamp>,
}

impl ExpirableWaitMeta {
    /// Returns the request identifier.
    #[must_use]
    pub const fn id(&self) -> Id {
        self.wait.request_id()
    }

    /// Returns the Run this request belongs to.
    #[must_use]
    pub const fn run(&self) -> Id {
        self.run
    }

    /// Returns the Bot whose gate protects this request.
    #[must_use]
    pub const fn bot(&self) -> Id {
        self.bot
    }

    /// Builds the expiry EventDraft that settles this due request.
    #[must_use]
    pub fn expiry_draft(self) -> EventDraft {
        self.wait.expiry_draft(self.run, self.bot, self.acting)
    }

    /// Returns the deterministic idempotency command ID for expiring this request.
    #[must_use]
    pub fn expiry_command(self) -> Id {
        self.wait.expiry_command()
    }
}

impl ExpirableWait {
    /// Returns the request identifier carried by this wait.
    #[must_use]
    pub const fn request_id(self) -> Id {
        match self {
            Self::Approval(id) | Self::Credential(id) | Self::Question(id) => id,
        }
    }

    /// Returns the EventKind recorded when this wait expires.
    #[must_use]
    pub const fn expiry_event_kind(self) -> EventKind {
        match self {
            Self::Approval(_) => EventKind::ApprovalExpired,
            Self::Credential(_) => EventKind::CredentialExpired,
            Self::Question(_) => EventKind::QuestionExpired,
        }
    }

    /// Returns the JSON payload field name for this wait's request ID.
    #[must_use]
    pub const fn payload_key(self) -> &'static str {
        match self {
            Self::Approval(_) => "approval",
            Self::Credential(_) => "request",
            Self::Question(_) => "question",
        }
    }

    /// Extracts an expirable wait from a request-opening Event, when applicable.
    #[must_use]
    pub fn from_request_event(event: &Event) -> Option<Self> {
        let (key, build): (&str, fn(Id) -> Self) = match event.kind {
            EventKind::ApprovalRequested => ("approval", Self::Approval),
            EventKind::VaultRequested => ("request", Self::Credential),
            EventKind::QuestionRequested => ("question", Self::Question),
            _ => return None,
        };
        event.data.get(key)?.as_str()?.parse().ok().map(build)
    }

    /// Returns whether this expirable wait matches a Run's current active wait.
    #[must_use]
    pub fn matches_active_wait(self, active: Option<&ActiveWait>) -> bool {
        match (self, active) {
            (Self::Approval(id), Some(ActiveWait::Approval(active))) => id == *active,
            (Self::Credential(id), Some(ActiveWait::VaultRequest(active))) => id == *active,
            (Self::Question(id), Some(ActiveWait::Question(active))) => id == *active,
            _ => false,
        }
    }

    /// Looks up the recorded request metadata in `state`, regardless of status.
    #[must_use]
    pub fn lookup(self, state: &State) -> Option<ExpirableWaitMeta> {
        self.lookup_with_cold(state, &ColdStore::complete())
    }

    /// Looks up the recorded request metadata in `state` and a cold snapshot,
    /// regardless of status.
    #[must_use]
    pub fn lookup_with_cold<C: ColdAccess>(
        self,
        state: &State,
        cold: &C,
    ) -> Option<ExpirableWaitMeta> {
        match self {
            Self::Approval(id) => match cold.approval(&id) {
                super::Lookup::Loaded(view) => Some(ExpirableWaitMeta {
                    wait: self,
                    run: view.run,
                    bot: view.bot,
                    acting: view.acting,
                    expires_at: view.expires_at,
                }),
                super::Lookup::Absent | super::Lookup::NotLoaded(_) => None,
            },
            Self::Credential(id) => match cold.vault_request(&id) {
                super::Lookup::Loaded(view) => Some(ExpirableWaitMeta {
                    wait: self,
                    run: view.run,
                    bot: view.bot,
                    acting: view.acting,
                    expires_at: view.expires_at,
                }),
                super::Lookup::Absent | super::Lookup::NotLoaded(_) => None,
            },
            Self::Question(id) => state.questions.get(&id).map(|view| ExpirableWaitMeta {
                wait: self,
                run: view.run,
                bot: view.bot,
                acting: view.acting,
                expires_at: view.expires_at,
            }),
        }
    }

    /// Evaluates whether a SQL-resolved Approval view is still pending with a
    /// live expiry deadline on its Waiting Run.
    #[must_use]
    pub fn pending_deadline_for_approval(
        state: &State,
        view: &ApprovalView,
    ) -> Option<(Timestamp, ExpirableWaitMeta)> {
        pending_meta(
            state,
            Self::Approval(view.approval),
            view.decided.is_none() && !view.expired,
            view.run,
            view.bot,
            view.acting,
            view.expires_at,
        )
    }

    /// Evaluates whether a SQL-resolved Vault request view is still pending
    /// with a live expiry deadline on its Waiting Run.
    #[must_use]
    pub fn pending_deadline_for_vault_request(
        state: &State,
        view: &VaultRequestView,
    ) -> Option<(Timestamp, ExpirableWaitMeta)> {
        pending_meta(
            state,
            Self::Credential(view.request),
            view.pending(),
            view.run,
            view.bot,
            view.acting,
            view.expires_at,
        )
    }

    /// Returns `(expires_at, meta)` when this request is still pending, its Run
    /// still actively waits on it, and it carries an expiry deadline.
    #[must_use]
    pub fn pending_deadline(self, state: &State) -> Option<(Timestamp, ExpirableWaitMeta)> {
        self.pending_deadline_with_cold(state, &ColdStore::complete())
    }

    /// Returns `(expires_at, meta)` using a cold snapshot for credential
    /// requests.
    #[must_use]
    pub fn pending_deadline_with_cold<C: ColdAccess>(
        self,
        state: &State,
        cold: &C,
    ) -> Option<(Timestamp, ExpirableWaitMeta)> {
        match self {
            Self::Approval(id) => {
                let super::Lookup::Loaded(view) = cold.approval(&id) else {
                    return None;
                };
                pending_meta(
                    state,
                    self,
                    view.decided.is_none() && !view.expired,
                    view.run,
                    view.bot,
                    view.acting,
                    view.expires_at,
                )
            }
            Self::Credential(id) => {
                let super::Lookup::Loaded(view) = cold.vault_request(&id) else {
                    return None;
                };
                pending_meta(
                    state,
                    self,
                    view.pending(),
                    view.run,
                    view.bot,
                    view.acting,
                    view.expires_at,
                )
            }
            Self::Question(id) => {
                let view = state.questions.get(&id)?;
                pending_meta(
                    state,
                    self,
                    view.pending(),
                    view.run,
                    view.bot,
                    view.acting,
                    view.expires_at,
                )
            }
        }
    }

    /// Returns every still-waiting request with an expiry deadline across all
    /// expirable wait kinds in one linear scan.
    #[must_use]
    pub fn all_pending<S: StateCollections>(state: &S) -> Vec<(Timestamp, ExpirableWaitMeta)> {
        let mut due = Vec::new();
        for question in state.questions() {
            if let Some(entry) = pending_meta(
                state,
                Self::Question(question.question),
                question.pending(),
                question.run,
                question.bot,
                question.acting,
                question.expires_at,
            ) {
                due.push(entry);
            }
        }
        due
    }

    /// Returns every still-waiting request with an expiry deadline, consulting
    /// a cold snapshot for credential requests.
    #[must_use]
    pub fn all_pending_with_cold<S: StateCollections, C: ColdAccess>(
        state: &S,
        cold: &C,
    ) -> Vec<(Timestamp, ExpirableWaitMeta)> {
        let mut due = Self::all_pending(state);
        for approval in cold.approvals() {
            if let Some(entry) = pending_meta(
                state,
                Self::Approval(approval.approval),
                approval.decided.is_none() && !approval.expired,
                approval.run,
                approval.bot,
                approval.acting,
                approval.expires_at,
            ) {
                due.push(entry);
            }
        }
        for request in cold.vault_requests() {
            if let Some(entry) = pending_meta(
                state,
                Self::Credential(request.request),
                request.pending(),
                request.run,
                request.bot,
                request.acting,
                request.expires_at,
            ) {
                due.push(entry);
            }
        }
        due
    }

    /// Builds the one EventDraft that expires this wait.
    #[must_use]
    pub fn expiry_draft(self, run: Id, bot: Id, acting: Id) -> EventDraft {
        let data = serde_json::json!({
            self.payload_key(): self.request_id(),
            "run": run,
        });
        EventDraft::new(self.expiry_event_kind(), Author::Bot(bot), data).acting(acting)
    }

    /// Returns the deterministic idempotency command ID for expiring this wait.
    #[must_use]
    pub fn expiry_command(self) -> Id {
        Id::from_deterministic(
            0,
            &[
                b"expiry",
                self.expiry_event_kind().as_str().as_bytes(),
                self.request_id().as_uuid().as_bytes(),
            ],
        )
    }
}

/// Returns whether a `Waiting` Run's active wait has an unattended `expires_at`
/// deadline that is already due (`expires_at <= now`).
///
/// An attended wait (no `expires_at`) or a future unattended wait
/// (`expires_at > now`) returns `false`.
#[must_use]
pub fn run_has_due_expiry(state: &State, run: &RunView, now: Timestamp) -> bool {
    run_has_due_expiry_with_cold(state, &ColdStore::complete(), run, now)
}

/// Returns whether `run` has an active Approval, Credential, or Question wait
/// at its due time, consulting a cold snapshot for credential requests.
#[must_use]
pub fn run_has_due_expiry_with_cold<C: ColdAccess>(
    state: &State,
    cold: &C,
    run: &RunView,
    now: Timestamp,
) -> bool {
    if run.status != RunStatus::Waiting {
        return false;
    }
    let expirable = match run.active_wait() {
        Some(ActiveWait::Approval(id)) => ExpirableWait::Approval(id),
        Some(ActiveWait::VaultRequest(id)) => ExpirableWait::Credential(id),
        Some(ActiveWait::Question(id)) => ExpirableWait::Question(id),
        Some(ActiveWait::Screen(_)) | None => return false,
    };
    expirable
        .pending_deadline_with_cold(state, cold)
        .is_some_and(|(at, meta)| meta.run == run.id && at <= now)
}

fn pending_meta<S: StateCollections>(
    state: &S,
    wait: ExpirableWait,
    pending: bool,
    run: Id,
    bot: Id,
    acting: Id,
    expires_at: Option<Timestamp>,
) -> Option<(Timestamp, ExpirableWaitMeta)> {
    if !pending {
        return None;
    }
    let at = expires_at?;
    let run_view = state.resident_run(&run)?;
    if run_view.status != RunStatus::Waiting
        || !wait.matches_active_wait(run_view.active_wait().as_ref())
    {
        return None;
    }
    Some((
        at,
        ExpirableWaitMeta {
            wait,
            run,
            bot,
            acting,
            expires_at: Some(at),
        },
    ))
}

/// Returns whether a Run's source Message was written by a User (excluding
/// non-User Run origins).
///
/// Checks `state.attended_runs` first so entities-hydrated Hot `State` without
/// cold Message history classifies active attended Runs identically to full
/// replay.
#[must_use]
pub fn run_is_attended(state: &State, run: &RunView) -> bool {
    match run.origin {
        RunOrigin::Automation
        | RunOrigin::Subagent
        | RunOrigin::SubagentDelivery
        | RunOrigin::ProcessEvent => false,
        RunOrigin::User | RunOrigin::BoardTask => state.attended_runs.contains(&run.id),
    }
}

/// Single authoritative expiry policy deciding whether a Run's requests expire.
///
/// - `RunOrigin::BoardTask` never expires (a blocked Task waits indefinitely).
/// - `Subagent` and `SubagentDelivery` Runs that belong to a live Board
///   Task's claim never expire: the Task's request waits for a person like
///   the Task itself. The claim is the one the caller resolved from the
///   record, so a parent that already ended and left Hot state still counts.
/// - `RunOrigin::Automation`, and Subagent Runs outside a Board Task claim,
///   are unattended and carry the Space's unattended expiry deadline.
/// - `RunOrigin::User` expires only when its initiating Message was not written
///   by a User (for example, a Bot handoff).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitExpiryPolicy {
    /// Requests wait without an unattended expiry deadline.
    NoExpiry,
    /// Requests expire after the Space's configured unattended period.
    Unattended,
}

impl WaitExpiryPolicy {
    /// Classifies `run`'s request-expiry policy using a SQL-resolved Thread
    /// Task instead of scanning Hot `state.tasks`.
    #[must_use]
    pub fn for_run_with_task(
        state: &State,
        run: &RunView,
        task: Option<&TaskView>,
        chain: Option<&TaskChain>,
    ) -> Self {
        match run.origin {
            RunOrigin::BoardTask => Self::NoExpiry,
            RunOrigin::Automation => Self::Unattended,
            RunOrigin::ProcessEvent => {
                if board_task_thread_with_task(state, run, task, chain)
                    || (task.is_some_and(|task| task.state == TaskState::InProgress)
                        && run.origin_attended)
                {
                    Self::NoExpiry
                } else {
                    Self::Unattended
                }
            }
            RunOrigin::Subagent | RunOrigin::SubagentDelivery => {
                if board_task_thread_with_task(state, run, task, chain) {
                    Self::NoExpiry
                } else {
                    Self::Unattended
                }
            }
            RunOrigin::User => {
                if run_is_attended(state, run) {
                    Self::NoExpiry
                } else {
                    Self::Unattended
                }
            }
        }
    }

    /// Classifies `run`'s request-expiry policy from the projection.
    ///
    /// `chain` is the claim of the Task in `run`'s Thread, resolved from the
    /// record by a caller that can read it. A caller holding only Hot state and
    /// a SQL-resolved Task passes both through [`Self::for_run_with_task`];
    /// without a Task this treats the Thread as ordinary.
    #[must_use]
    pub fn for_run(state: &State, run: &RunView, chain: Option<&TaskChain>) -> Self {
        let task = chain.map(|chain| &chain.task);
        Self::for_run_with_task(state, run, task, chain)
    }

    /// Computes the deadline for a request made at `now`.
    #[must_use]
    pub fn deadline(self, now: Timestamp, unattended_expiry: Duration) -> Option<Timestamp> {
        match self {
            Self::NoExpiry => None,
            Self::Unattended => {
                let micros = i64::try_from(unattended_expiry.as_micros()).ok()?;
                Timestamp::from_microseconds(now.as_microseconds().checked_add(micros)?)
            }
        }
    }
}

/// Whether a Run participates in a Board Task's live claim.
fn board_task_thread_with_task(
    state: &State,
    run: &RunView,
    task: Option<&TaskView>,
    chain: Option<&TaskChain>,
) -> bool {
    let Some(task) = task else {
        return false;
    };
    if !super::task_chain::is_bound_task(task) {
        return false;
    }
    let hot;
    let chain = match chain {
        Some(chain) => chain,
        None => {
            hot = state.task_chain(task);
            &hot
        }
    };
    chain.relation(run) != super::Relation::Foreign
}

/// Why one account may not answer a takeover request, when it may not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlRequestRefusal {
    /// Refused: the Run acts for another User; only its acting User answers.
    Acting,
    /// Refused: the account cannot reach the Conversation or its Bot.
    Unreachable,
}

impl State {
    /// Returns why one account may not answer a Run's takeover request.
    ///
    /// `control_decide` maps a refusal to the error it has always reported,
    /// and the attention projection offers only the requests this rule admits.
    /// A takeover belongs to the User the Run acts for, in a Chat it may use
    /// and in a Group it may post to.
    pub fn control_request_refusal(
        &self,
        run: &RunView,
        account: Id,
    ) -> Option<ControlRequestRefusal> {
        if run.acting != account {
            return Some(ControlRequestRefusal::Acting);
        }
        // Board takeover requests require the same live Grants as the Run.
        if crate::state::StateAccess::is_threaded_container(self, run.chat) {
            if !self.can_act_in_conversation(run.chat, run.bot, account) {
                return Some(ControlRequestRefusal::Unreachable);
            }
        } else if self.can_use_bot(run.bot, account).is_none() {
            return Some(ControlRequestRefusal::Unreachable);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use neha::record::{
        ApprovalReason, ControlAnswer, EventData, QuestionDecision, QuestionInput, RunOrigin,
        RunStatus, RunWaitReason,
    };
    use neha::seq::Seq;
    use neha::vault::VaultKind;

    use super::*;
    use crate::state::{ApprovalView, QuestionView, RunView, VaultRequestView, WakeupState};

    fn blank_run(status: RunStatus) -> RunView {
        RunView {
            queued_at: None,
            cwd_configured: false,
            id: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            settles_command: false,
            allow_silent: false,
            origin: RunOrigin::User,
            origin_attended: false,
            origin_automation: None,
            automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            budget_deadline: None,
            message: Id::new(),
            thread_id: None,
            subagent: None,
            subagent_title: None,
            subagent_parent: None,
            input: None,
            result: None,
            delivered: false,
            tainted: None,
            external_taint: None,
            seq: Seq::from_i64(1).unwrap(),
            started: Some(Seq::from_i64(1).unwrap()),
            started_at: Some(Timestamp::UNIX_EPOCH),
            finished_at: None,
            status,
            reply: None,
            usage: None,
            usage_seq: Seq::ZERO,
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            once_read_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
            locale: None,
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Kind {
        Approval,
        Question,
        Vault,
        Screen,
    }

    fn enter_event(kind: Kind, id: Id) -> WaitTransition<'static> {
        match kind {
            Kind::Approval => WaitTransition::EnterApproval(id),
            Kind::Question => WaitTransition::EnterQuestion(id),
            Kind::Vault => WaitTransition::EnterVaultRequest {
                request: id,
                step: 1,
                call: "call-1".to_owned(),
            },
            Kind::Screen => WaitTransition::ScreenWait {
                reason: RunWaitReason::ControlRequest,
                text: Some("Take control".to_owned()),
                answer: None,
                request: Some(id),
                computer: None,
            },
        }
    }

    #[test]
    fn active_waits_for_chat_lists_each_wait_in_run_order_and_only_that_chat() {
        let owner = Id::new();
        let computer = Id::new();
        let other_computer = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let chat = Id::new();
        let other_chat = Id::new();
        let approval = Id::new();
        let question = Id::new();
        let question_message = Id::new();
        let vault = Id::new();
        let control = Id::new();
        let other_approval = Id::new();
        let run_approval = Id::new();
        let run_question = Id::new();
        let run_vault = Id::new();
        let run_control = Id::new();
        let run_other = Id::new();
        let run_working = Id::new();
        let mut state = super::super::ReplayState::default();
        let mut seq = 1_i64;
        let mut next = |kind: EventKind, author: Author, acting: Option<Id>, data| {
            let event = Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind,
                version: 1,
                at: Timestamp::from_microseconds(seq * 1_000_000).unwrap(),
                author,
                acting,
                command: None,
                data,
            };
            seq += 1;
            event
        };

        let mut events = vec![
            next(
                EventKind::UserJoined,
                Author::User(owner),
                None,
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
            ),
            next(
                EventKind::ComputerCreated,
                Author::User(owner),
                None,
                serde_json::json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp"}),
            ),
            next(
                EventKind::BotCreated,
                Author::User(owner),
                None,
                serde_json::json!({"bot": bot, "owner": owner, "name": "B", "computer": computer, "chat": chat}),
            ),
            next(
                EventKind::ChatCreated,
                Author::User(owner),
                None,
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            next(
                EventKind::ComputerCreated,
                Author::User(owner),
                None,
                serde_json::json!({"computer": other_computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/other"}),
            ),
            next(
                EventKind::BotCreated,
                Author::User(owner),
                None,
                serde_json::json!({"bot": other_bot, "owner": owner, "name": "Other", "computer": other_computer, "chat": other_chat}),
            ),
            next(
                EventKind::ChatCreated,
                Author::User(owner),
                None,
                serde_json::json!({"chat": other_chat, "owner": owner, "bot": other_bot}),
            ),
        ];
        for (run, run_chat, run_bot) in [
            (run_approval, chat, bot),
            (run_question, chat, bot),
            (run_vault, chat, bot),
            (run_control, chat, bot),
            (run_other, other_chat, other_bot),
            (run_working, chat, bot),
        ] {
            let command = Id::new();
            let message = Id::new();
            events.push(next(
                EventKind::RunQueued,
                Author::Bot(run_bot),
                Some(owner),
                serde_json::json!({"run": run, "chat": run_chat, "bot": run_bot, "command": command, "message": message}),
            ));
            events.push(next(
                EventKind::RunStarted,
                Author::Bot(run_bot),
                Some(owner),
                serde_json::json!({"run": run, "chat": run_chat, "bot": run_bot, "command": command, "message": message}),
            ));
        }
        // The waits are recorded out of Run order so the result must sort by
        // each Run's own sequence rather than by the request event.
        events.extend([
            next(
                EventKind::VaultRequested,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({
                    "request": vault,
                    "run": run_vault,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": "call-vault",
                    "kind": "secret",
                    "name": "api-key",
                    "label": "API key",
                    "purpose": "call API",
                }),
            ),
            next(
                EventKind::ApprovalRequested,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({
                    "approval": approval,
                    "run": run_approval,
                    "bot": bot,
                    "computer": computer,
                    "chat": chat,
                    "acting": owner,
                    "action": Id::new(),
                    "index": 0,
                    "step": 1,
                    "call": "call-approval",
                    "tool": "shell",
                    "arguments": {"command": "true"},
                    "summary": "run a shell command",
                    "reason": "rule",
                    "cautions": [],
                }),
            ),
            next(
                EventKind::RunWaiting,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({
                    "run": run_control,
                    "reason": "control_request",
                    "text": "Sign in, then tell me.",
                    "request": control,
                }),
            ),
            next(
                EventKind::MessageAdded,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({
                    "message": question_message,
                    "chat": chat,
                    "text": "Continue?",
                    "run": run_question,
                    "card": {
                        "kind": "question",
                        "question": question,
                        "input": {"text": "Continue?"},
                    },
                }),
            ),
            next(
                EventKind::QuestionRequested,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({
                    "question": question,
                    "message": question_message,
                    "run": run_question,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": "call-question",
                    "input": {"text": "Continue?"},
                }),
            ),
            next(
                EventKind::ApprovalRequested,
                Author::Bot(other_bot),
                Some(owner),
                serde_json::json!({
                    "approval": other_approval,
                    "run": run_other,
                    "bot": other_bot,
                    "computer": other_computer,
                    "chat": other_chat,
                    "acting": owner,
                    "action": Id::new(),
                    "index": 0,
                    "step": 1,
                    "call": "call-other",
                    "tool": "shell",
                    "arguments": {"command": "true"},
                    "summary": "run a shell command",
                    "reason": "rule",
                    "cautions": [],
                }),
            ),
        ]);
        for event in events {
            state.apply(&event).unwrap();
        }

        assert_eq!(
            active_waits_for_chat(state.hot(), chat),
            vec![
                (run_approval, ActiveWait::Approval(approval)),
                (run_question, ActiveWait::Question(question)),
                (run_vault, ActiveWait::VaultRequest(vault)),
                (
                    run_control,
                    ActiveWait::Screen(RunWaitView {
                        reason: RunWaitReason::ControlRequest,
                        text: Some("Sign in, then tell me.".to_owned()),
                        answer: None,
                        request: Some(control),
                        computer: Some(computer),
                    }),
                ),
            ],
            "only this Chat's waiting Runs, each in Run order"
        );
        assert_eq!(
            active_waits_for_chat(state.hot(), other_chat),
            vec![(run_other, ActiveWait::Approval(other_approval))],
            "another Chat keeps its own waits"
        );

        let decided = Event {
            seq: Seq::from_i64(seq).unwrap(),
            kind: EventKind::ApprovalDecided,
            version: 1,
            at: Timestamp::from_microseconds(seq * 1_000_000).unwrap(),
            author: Author::User(owner),
            acting: Some(owner),
            command: None,
            data: serde_json::json!({
                "approval": approval,
                "run": run_approval,
                "user": owner,
                "allow": true,
                "lasting": false,
            }),
        };
        state.apply(&decided).unwrap();
        assert!(
            active_waits_for_chat(state.hot(), chat)
                .iter()
                .all(|(run, _)| *run != run_approval),
            "a decided Approval is no longer an active wait"
        );
    }

    #[test]
    fn opening_any_second_wait_on_an_already_waiting_run_is_rejected_for_every_pair() {
        let all = [Kind::Approval, Kind::Question, Kind::Vault, Kind::Screen];
        for first in all {
            for second in all {
                let first_id = Id::new();
                let second_id = Id::new();

                let mut view = blank_run(RunStatus::Running);
                transition(&mut view, enter_event(first, first_id)).unwrap();
                assert_eq!(view.status, RunStatus::Waiting);
                assert!(view.active_wait().is_some());

                let view_before = view.clone();
                transition(&mut view, enter_event(second, second_id))
                    .expect_err("second wait must be rejected on RunView");
                assert_eq!(view, view_before, "rejected transition mutates nothing");
            }
        }
    }

    #[test]
    fn half_states_and_unclosed_declined_takeover_reject_new_waits() {
        let all = [Kind::Approval, Kind::Question, Kind::Vault, Kind::Screen];

        // A denied approval resumes the Run, so it accepts the next wait.
        let mut view = blank_run(RunStatus::Running);
        let approval = Id::new();
        transition(&mut view, WaitTransition::EnterApproval(approval)).unwrap();
        transition(
            &mut view,
            WaitTransition::DecideApproval {
                approval,
                allow: false,
            },
        )
        .unwrap();
        assert_eq!(view.status, RunStatus::Running);
        assert!(view.active_wait().is_none());
        transition(&mut view, enter_event(Kind::Question, Id::new())).unwrap();

        // Declined takeover before RunResumed (status is Running, active screen wait still held).
        for second in all {
            let mut view = blank_run(RunStatus::Running);
            let req = Id::new();
            transition(&mut view, enter_event(Kind::Screen, req)).unwrap();
            transition(
                &mut view,
                WaitTransition::ScreenWait {
                    reason: RunWaitReason::ControlRequest,
                    text: None,
                    answer: Some(ControlAnswer::NotNow),
                    request: Some(req),
                    computer: None,
                },
            )
            .unwrap();
            assert_eq!(view.status, RunStatus::Running);
            assert!(
                transition(&mut view, enter_event(second, Id::new())).is_err(),
                "unclosed declined takeover must reject {second:?}"
            );
        }
    }

    #[test]
    fn vault_saved_and_overlapping_screen_wait_preserve_state_and_wakeup_parity() {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let request = Id::new();
        let takeover = Id::new();
        let mut state = super::super::ReplayState::default();
        let mut seq = 1_i64;
        let mut next = |kind: EventKind, author: Author, acting: Option<Id>, data| {
            let event = Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind,
                version: 1,
                at: Timestamp::from_microseconds(seq * 1_000_000).unwrap(),
                author,
                acting,
                command: None,
                data,
            };
            seq += 1;
            event
        };

        let setup = [
            next(
                EventKind::UserJoined,
                Author::User(owner),
                None,
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
            ),
            next(
                EventKind::ComputerCreated,
                Author::User(owner),
                None,
                serde_json::json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp"}),
            ),
            next(
                EventKind::BotCreated,
                Author::User(owner),
                None,
                serde_json::json!({"bot": bot, "owner": owner, "name": "B", "computer": computer, "chat": chat}),
            ),
            next(
                EventKind::ChatCreated,
                Author::User(owner),
                None,
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            next(
                EventKind::RunQueued,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            ),
            next(
                EventKind::RunStarted,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            ),
        ];
        for event in setup {
            state.apply(&event).unwrap();
        }
        let mut wakeup =
            WakeupState::from_state(&state, &crate::state::ColdStore::complete()).unwrap();

        let sequence = [
            next(
                EventKind::VaultRequested,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({
                    "request": request,
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": "call-vault",
                    "kind": "secret",
                    "name": "api-key",
                    "label": "API key",
                    "purpose": "call API",
                }),
            ),
            next(
                EventKind::VaultSaved,
                Author::User(owner),
                Some(owner),
                serde_json::json!({
                    "entry": request,
                    "owner": owner,
                    "kind": "secret",
                    "name": "api-key",
                    "label": "API key",
                    "hint": "call API",
                    "bots": neha::vault::VaultBots::All,
                    "request": request,
                    "replaced": null,
                    "sealed": Id::new(),
                }),
            ),
            next(
                EventKind::RunWaiting,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({
                    "run": run,
                    "reason": "control_request",
                    "text": "Please sign in.",
                    "request": takeover,
                }),
            ),
            next(
                EventKind::VaultAnswered,
                Author::Bot(bot),
                Some(owner),
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "call": "call-vault",
                    "answer": "saved",
                }),
            ),
        ];

        for (step, event) in sequence.into_iter().enumerate() {
            state.apply(&event).unwrap();
            wakeup
                .apply_event(&event, state.hot(), state.cold())
                .unwrap();
            let rebuilt = WakeupState::from_state(&state, state.cold()).unwrap();
            assert_eq!(
                wakeup, rebuilt,
                "incremental WakeupState must match rebuilt State at step {step}"
            );
            if step == 2 {
                // Overlapping screen wait while VaultSaved is still unanswered.
                assert_eq!(state.runs[&run].status, RunStatus::Waiting);
                assert_eq!(state.runs[&run].vault_request, Some(request));
                assert!(state.runs[&run].waiting.is_some());
            }
        }
        assert_eq!(state.runs[&run].status, RunStatus::Waiting);
        assert_eq!(state.runs[&run].vault_request, None);
        assert!(state.runs[&run].waiting.is_some());
    }

    #[test]
    fn expirable_wait_covers_every_expiring_kind_exhaustively() {
        let mut state = super::super::ReplayState::default();
        let deadline = Timestamp::from_microseconds(500_000_000).unwrap();
        let approval_id = Id::new();
        let vault_id = Id::new();
        let question_id = Id::new();

        let mut approval_run = blank_run(RunStatus::Waiting);
        approval_run.approval = Some(approval_id);
        let mut vault_run = blank_run(RunStatus::Waiting);
        vault_run.vault_request = Some(vault_id);
        let mut question_run = blank_run(RunStatus::Waiting);
        question_run.question = Some(question_id);

        state.cold_mut().push_approval(ApprovalView {
            approval: approval_id,
            run: approval_run.id,
            bot: approval_run.bot,
            computer: Id::new(),
            transfer_from: None,
            app: None,
            chat: approval_run.chat,
            thread: None,
            subagent_title: None,
            acting: approval_run.acting,
            action: Id::new(),
            index: 0,
            step: 1,
            call: "c1".to_owned(),
            tool: "shell".to_owned(),
            arguments: serde_json::json!({}),
            summary: "run".to_owned(),
            reason: ApprovalReason::Rule,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            grant_folder: None,
            read_grant_folder: None,
            cwd: None,
            path_style: None,
            ssh_settings: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            mcp_url_plan: None,
            cautions: Vec::new(),
            decided: None,
            expires_at: Some(deadline),
            review_reason: None,
            review_context: None,
            review_unavailable: false,
            review_failed: false,
            http_fill_origin: None,
            outgoing_draft: None,
            decided_outgoing_draft: None,
            expired: false,
            handoff: false,
            seq: Seq::from_i64(2).unwrap(),
        });
        state.cold_mut().insert_vault_request(
            vault_id,
            VaultRequestView {
                request: vault_id,
                run: vault_run.id,
                chat: vault_run.chat,
                bot: vault_run.bot,
                acting: vault_run.acting,
                step: 1,
                index: 0,
                call: "c2".to_owned(),
                kind: VaultKind::Secret,
                name: "k".to_owned(),
                label: "K".to_owned(),
                purpose: "p".to_owned(),
                replace: None,
                template: None,
                schema: None,
                defaults: None,
                ephemeral_only: false,
                granted_entry: None,
                granted_persistent: false,
                saved: false,
                declined: false,
                expired: false,
                answered: false,
                expires_at: Some(deadline),
                seq: Seq::from_i64(3).unwrap(),
            },
        );
        state.questions.insert(
            question_id,
            QuestionView {
                question: question_id,
                message: Id::new(),
                run: question_run.id,
                chat: question_run.chat,
                bot: question_run.bot,
                acting: question_run.acting,
                step: 1,
                index: 0,
                call: "c3".to_owned(),
                input: QuestionInput {
                    text: "Continue?".to_owned(),
                    options: None,
                    multi: None,
                    fields: None,
                    detail: None,
                },
                decision: None,
                answer: None,
                expired: false,
                closed: false,
                expires_at: Some(deadline),
                seq: Seq::from_i64(4).unwrap(),
            },
        );
        for run in [&approval_run, &vault_run, &question_run] {
            state.runs.insert(run.id, run.clone());
        }

        let cases = [
            (
                ExpirableWait::Approval(approval_id),
                EventKind::ApprovalRequested,
                EventKind::ApprovalExpired,
                approval_run.id,
                approval_run.bot,
                approval_run.acting,
            ),
            (
                ExpirableWait::Credential(vault_id),
                EventKind::VaultRequested,
                EventKind::CredentialExpired,
                vault_run.id,
                vault_run.bot,
                vault_run.acting,
            ),
            (
                ExpirableWait::Question(question_id),
                EventKind::QuestionRequested,
                EventKind::QuestionExpired,
                question_run.id,
                question_run.bot,
                question_run.acting,
            ),
        ];

        let all = ExpirableWait::all_pending_with_cold(state.hot(), state.cold());
        assert_eq!(all.len(), 3);

        for (wait, req_kind, exp_kind, run_id, bot_id, acting_id) in cases {
            assert_eq!(wait.expiry_event_kind(), exp_kind);
            let event = Event {
                seq: Seq::ZERO,
                kind: req_kind,
                version: 1,
                at: Timestamp::UNIX_EPOCH,
                author: Author::Bot(bot_id),
                acting: Some(acting_id),
                command: None,
                data: serde_json::json!({ wait.payload_key(): wait.request_id() }),
            };
            assert_eq!(ExpirableWait::from_request_event(&event), Some(wait));
            let (at, meta) = wait
                .pending_deadline_with_cold(state.hot(), state.cold())
                .expect("pending wait must resolve");
            assert_eq!(at, deadline);
            assert_eq!(meta.run, run_id);
            assert_eq!(meta.bot, bot_id);
            assert_eq!(meta.acting, acting_id);
            let draft = meta.expiry_draft();
            assert_eq!(draft.kind, exp_kind);
            // Verify expiry draft decodes cleanly as the exact record event type.
            let decoded = draft.kind.decode(&draft.data).expect("valid expiry draft");
            match (wait, decoded) {
                (ExpirableWait::Approval(id), EventData::ApprovalExpired(d)) => {
                    assert_eq!((d.approval, d.run), (id, run_id));
                }
                (ExpirableWait::Credential(id), EventData::CredentialExpired(d)) => {
                    assert_eq!((d.request, d.run), (id, run_id));
                }
                (ExpirableWait::Question(id), EventData::QuestionExpired(d)) => {
                    assert_eq!((d.question, d.run), (id, run_id));
                }
                other => panic!("unexpected decoded expiry event: {other:?}"),
            }
        }
    }

    #[test]
    fn wait_expiry_policy_covers_every_run_origin() {
        let mut state = super::super::ReplayState::default();
        let user = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let user_msg = Id::new();
        let bot_msg = Id::new();
        let make = |origin, message| {
            let mut run = blank_run(RunStatus::Running);
            run.chat = chat;
            run.origin = origin;
            run.message = message;
            run
        };

        let attended_user = make(RunOrigin::User, user_msg);
        state.attended_runs.insert(attended_user.id);
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &attended_user, None),
            WaitExpiryPolicy::NoExpiry
        );
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &make(RunOrigin::User, bot_msg), None),
            WaitExpiryPolicy::Unattended
        );
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &make(RunOrigin::User, Id::new()), None,),
            WaitExpiryPolicy::Unattended
        );
        // Hydrated Hot state records attended runs without cold Message history.
        let hydrated_attended = make(RunOrigin::User, Id::new());
        state.attended_runs.insert(hydrated_attended.id);
        assert!(run_is_attended(&state, &hydrated_attended));
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &hydrated_attended, None),
            WaitExpiryPolicy::NoExpiry
        );
        // BoardTask never carries an unattended expiry regardless of root author.
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &make(RunOrigin::BoardTask, user_msg), None),
            WaitExpiryPolicy::NoExpiry
        );
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &make(RunOrigin::BoardTask, bot_msg), None),
            WaitExpiryPolicy::NoExpiry
        );
        for origin in [
            RunOrigin::Automation,
            RunOrigin::Subagent,
            RunOrigin::SubagentDelivery,
        ] {
            assert_eq!(
                WaitExpiryPolicy::for_run(&state, &make(origin, user_msg), None),
                WaitExpiryPolicy::Unattended
            );
        }

        // A Subagent of a live Board Task claim waits like the Task: the
        // request a person answers has no unattended expiry.
        let task = Id::new();
        let mut binding = make(RunOrigin::BoardTask, user_msg);
        binding.bot = bot;
        binding.acting = user;
        let binding_id = binding.id;
        state.runs.insert(binding_id, binding);
        let mut task = crate::state::TaskView {
            task,
            group: chat,
            root_message: user_msg,
            origin_message: None,
            external_taint: None,
            thread: user_msg,
            title: None,
            owner: user,
            assignee: Some(bot),
            tags: Vec::new(),
            needs: Vec::new(),
            state: neha::record::TaskState::Claimed,
            active_run: Some(binding_id),
            claimed_by: Some(bot),
            created: Timestamp::UNIX_EPOCH,
            changed_seq: Seq::ZERO,
            state_reason: None,
            state_history: None,
            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
        };
        state.cold_mut().insert_task(task.task, task.clone());
        let mut claim_run = |origin: RunOrigin, subagent: bool| {
            let mut run = make(origin, user_msg);
            run.bot = bot;
            run.acting = user;
            run.seq = Seq::from_i64(2).unwrap();
            run.subagent_parent = Some(binding_id);
            run.subagent = subagent.then(Id::new);
            state.runs.insert(run.id, run.clone());
            run
        };
        let subagent_run = claim_run(RunOrigin::Subagent, true);
        let delivery_run = claim_run(RunOrigin::SubagentDelivery, false);
        assert_eq!(
            WaitExpiryPolicy::for_run_with_task(&state, &subagent_run, Some(&task), None),
            WaitExpiryPolicy::NoExpiry
        );
        // A delivery Run carries the claim only while the Task binds it: the
        // reactor binds it in the same commit that queues it.
        task.active_run = Some(delivery_run.id);
        state.cold_mut().insert_task(task.task, task.clone());
        assert_eq!(
            WaitExpiryPolicy::for_run_with_task(&state, &delivery_run, Some(&task), None),
            WaitExpiryPolicy::NoExpiry
        );
        task.active_run = Some(binding_id);
        state.cold_mut().insert_task(task.task, task.clone());
        // An ordinary Run of the same Thread expires like any unattended one.
        let ordinary = make(RunOrigin::User, bot_msg);
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &ordinary, None),
            WaitExpiryPolicy::Unattended
        );
        // A `notify_on_exit` ProcessEvent wake linked to the live claim never
        // expires while the Task is bound (T1).
        let mut process_wake = make(RunOrigin::ProcessEvent, user_msg);
        process_wake.bot = bot;
        process_wake.acting = user;
        process_wake.seq = Seq::from_i64(3).unwrap();
        process_wake.subagent_parent = Some(binding_id);
        let process_wake_id = process_wake.id;
        state.runs.insert(process_wake_id, process_wake.clone());
        task.active_run = Some(process_wake_id);
        state.cold_mut().insert_task(task.task, task.clone());
        assert_eq!(
            WaitExpiryPolicy::for_run_with_task(&state, &process_wake, Some(&task), None),
            WaitExpiryPolicy::NoExpiry,
            "a ProcessEvent wake inside a bound Task claim must not expire"
        );
        task.active_run = Some(binding_id);
        state.cold_mut().insert_task(task.task, task.clone());

        // An attended ProcessEvent wake in an InProgress Task never expires (T2).
        let mut in_progress = task.clone();
        in_progress.state = neha::record::TaskState::InProgress;
        in_progress.active_run = None;
        in_progress.claimed_by = None;
        state.cold_mut().insert_task(task.task, in_progress.clone());
        let mut attended_wake = make(RunOrigin::ProcessEvent, user_msg);
        attended_wake.bot = bot;
        attended_wake.acting = user;
        attended_wake.origin_attended = true;
        state.runs.insert(attended_wake.id, attended_wake.clone());
        assert_eq!(
            WaitExpiryPolicy::for_run_with_task(&state, &attended_wake, Some(&in_progress), None),
            WaitExpiryPolicy::NoExpiry,
            "an attended ProcessEvent wake in an InProgress Task must not expire"
        );
        // Automation/Watcher ProcessEvent wakes stay unattended (T2 control).
        let mut automation_wake = make(RunOrigin::ProcessEvent, bot_msg);
        automation_wake.bot = bot;
        automation_wake.acting = user;
        automation_wake.origin_attended = false;
        state
            .runs
            .insert(automation_wake.id, automation_wake.clone());
        assert_eq!(
            WaitExpiryPolicy::for_run_with_task(&state, &automation_wake, Some(&in_progress), None),
            WaitExpiryPolicy::Unattended,
            "an unattended ProcessEvent wake keeps its 30-minute expiry"
        );
        // A ProcessEvent wake outside any Task keeps the unattended expiry.
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &attended_wake, None),
            WaitExpiryPolicy::Unattended,
            "an attended ProcessEvent wake outside a Task stays unattended"
        );
        state.cold_mut().insert_task(task.task, task.clone());

        // Once the Task is done, the same Thread is an ordinary unattended one.
        task.state = neha::record::TaskState::Completed;
        state.cold_mut().insert_task(task.task, task.clone());
        for origin in [RunOrigin::Subagent, RunOrigin::SubagentDelivery] {
            let mut run = make(origin, user_msg);
            run.subagent_parent = Some(binding_id);
            run.subagent = (origin == RunOrigin::Subagent).then(Id::new);
            assert_eq!(
                WaitExpiryPolicy::for_run_with_task(&state, &run, Some(&task), None),
                WaitExpiryPolicy::Unattended
            );
        }
    }

    #[test]
    fn classify_resume_separates_resumable_recovering_and_denied() {
        let mut state = super::super::ReplayState::default();
        let run = blank_run(RunStatus::Running);
        let run_id = run.id;
        state.runs.insert(run_id, run.clone());

        assert_eq!(state.resume_kind(&state.runs[&run_id]), None);
        assert!(needs_startup_recovery_with_cold(
            &state,
            state.cold(),
            &state.runs[&run_id]
        ));

        // Recovered run classifies as Recovering, never Resumable.
        state.mark_recovered(run_id);
        assert_eq!(
            state.resume_kind(&state.runs[&run_id]),
            Some(ResumeKind::Recovering)
        );
        assert!(!state.is_resumable(&state.runs[&run_id]));
        assert!(state.ready_to_resume(&state.runs[&run_id]));

        // Allowed approval takes precedence as Resumable over Recovering and
        // is excluded from startup recovery.
        let approval_id = Id::new();
        state.cold_mut().push_approval(ApprovalView {
            approval: approval_id,
            run: run_id,
            bot: run.bot,
            computer: Id::new(),
            transfer_from: None,
            app: None,
            chat: run.chat,
            thread: None,
            subagent_title: None,
            acting: run.acting,
            action: Id::new(),
            index: 0,
            step: 1,
            call: "c1".to_owned(),
            tool: "shell".to_owned(),
            arguments: serde_json::json!({}),
            summary: "run".to_owned(),
            reason: ApprovalReason::Rule,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            grant_folder: None,
            read_grant_folder: None,
            cwd: None,
            path_style: None,
            ssh_settings: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            mcp_url_plan: None,
            cautions: Vec::new(),
            decided: Some(true),
            expires_at: None,
            review_reason: None,
            review_context: None,
            review_unavailable: false,
            review_failed: false,
            http_fill_origin: None,
            outgoing_draft: None,
            decided_outgoing_draft: None,
            expired: false,
            handoff: false,
            seq: Seq::from_i64(2).unwrap(),
        });
        assert_eq!(
            state.resume_kind(&state.runs[&run_id]),
            Some(ResumeKind::Resumable(ResumableWait::Approval(approval_id)))
        );
        assert!(!needs_startup_recovery_with_cold(
            &state,
            state.cold(),
            &state.runs[&run_id]
        ));

        // A denial is a settled wait: the Run resumes and reads its skip.
        if let crate::state::Lookup::Loaded(view) = state.cold_mut().approval_mut(&approval_id) {
            view.decided = Some(false);
        }
        state.runs.get_mut(&run_id).unwrap().status = RunStatus::Running;
        assert_eq!(
            state.resume_kind(&state.runs[&run_id]),
            Some(ResumeKind::Resumable(ResumableWait::Approval(approval_id)))
        );
        assert!(state.ready_to_resume(&state.runs[&run_id]));
        assert!(!needs_startup_recovery_with_cold(
            &state,
            state.cold(),
            &state.runs[&run_id]
        ));
    }

    #[test]
    fn classify_resume_picks_the_latest_settled_wait_in_an_unfinished_step() {
        let make_question =
            |run: &RunView, question: Id, index: u32, call: &str, seq: i64| QuestionView {
                question,
                message: Id::new(),
                run: run.id,
                chat: run.chat,
                bot: run.bot,
                acting: run.acting,
                step: 1,
                index,
                call: call.to_owned(),
                input: QuestionInput {
                    text: "Continue?".to_owned(),
                    options: None,
                    multi: None,
                    fields: None,
                    detail: None,
                },
                decision: Some(QuestionDecision::Answered {
                    text: "Yes".to_owned(),
                    option: None,
                    options: None,
                    answers: None,
                }),
                answer: None,
                expired: false,
                closed: false,
                expires_at: None,
                seq: Seq::from_i64(seq).unwrap(),
            };
        let make_approval =
            |run: &RunView, approval: Id, index: u32, call: &str, decided, expired, seq: i64| {
                ApprovalView {
                    approval,
                    run: run.id,
                    bot: run.bot,
                    computer: Id::new(),
                    transfer_from: None,
                    app: None,
                    chat: run.chat,
                    thread: None,
                    subagent_title: None,
                    acting: run.acting,
                    action: Id::new(),
                    index,
                    step: 1,
                    call: call.to_owned(),
                    tool: "shell".to_owned(),
                    arguments: serde_json::json!({}),
                    summary: "run".to_owned(),
                    reason: ApprovalReason::Rule,
                    ambiguous: false,
                    rule: None,
                    lasting_scope: None,
                    lasting_scope_display: None,
                    server: None,
                    skill: None,
                    script: None,
                    script_sha256: None,
                    grant_folder: None,
                    read_grant_folder: None,
                    cwd: None,
                    path_style: None,
                    ssh_settings: None,
                    transfer_from_settings: None,
                    ssh_host_key_fingerprint: None,
                    mcp_url_plan: None,
                    cautions: Vec::new(),
                    decided,
                    expires_at: None,
                    review_reason: None,
                    review_context: None,
                    review_unavailable: false,
                    review_failed: false,
                    http_fill_origin: None,
                    outgoing_draft: None,
                    decided_outgoing_draft: None,
                    expired,
                    handoff: false,
                    seq: Seq::from_i64(seq).unwrap(),
                }
            };
        let make_vault =
            |run: &RunView, request: Id, index: u32, call: &str, seq: i64| VaultRequestView {
                request,
                run: run.id,
                chat: run.chat,
                bot: run.bot,
                acting: run.acting,
                step: 1,
                index,
                call: call.to_owned(),
                kind: VaultKind::Secret,
                name: "k".to_owned(),
                label: "K".to_owned(),
                purpose: "p".to_owned(),
                replace: None,
                template: None,
                schema: None,
                defaults: None,
                ephemeral_only: false,
                granted_entry: None,
                granted_persistent: false,
                saved: true,
                declined: false,
                expired: false,
                answered: false,
                expires_at: None,
                seq: Seq::from_i64(seq).unwrap(),
            };

        // Answered Question (seq 2) followed by allowed Approval (seq 3).
        let mut state = super::super::ReplayState::default();
        let run = blank_run(RunStatus::Running);
        let run_id = run.id;
        state.runs.insert(run_id, run.clone());
        let question_id = Id::new();
        let approval_id = Id::new();
        state
            .questions
            .insert(question_id, make_question(&run, question_id, 0, "c0", 2));
        state.cold_mut().push_approval(make_approval(
            &run,
            approval_id,
            1,
            "c1",
            Some(true),
            false,
            3,
        ));
        assert_eq!(
            classify_resume_with_cold(&state, state.cold(), &state.runs[&run_id]),
            Some(ResumeKind::Resumable(ResumableWait::Approval(approval_id)))
        );

        // Saved VaultRequest (seq 4) after the Approval beats both.
        let vault_id = Id::new();
        state
            .cold_mut()
            .insert_vault_request(vault_id, make_vault(&run, vault_id, 2, "c2", 4));
        assert_eq!(
            classify_resume_with_cold(&state, state.cold(), &state.runs[&run_id]),
            Some(ResumeKind::Resumable(ResumableWait::VaultRequest(vault_id)))
        );

        // Later allowed Approval (seq 5) after a saved VaultRequest wins.
        let later_approval_id = Id::new();
        state.cold_mut().push_approval(make_approval(
            &run,
            later_approval_id,
            3,
            "c3",
            Some(true),
            false,
            5,
        ));
        assert_eq!(
            classify_resume_with_cold(&state, state.cold(), &state.runs[&run_id]),
            Some(ResumeKind::Resumable(ResumableWait::Approval(
                later_approval_id
            )))
        );

        // Expired or denied Approval (seq 2) followed by answered Question (seq 3).
        for (decided, expired) in [(None, true), (Some(false), false)] {
            let mut state = super::super::ReplayState::default();
            let run = blank_run(RunStatus::Running);
            let run_id = run.id;
            state.runs.insert(run_id, run.clone());
            let approval_id = Id::new();
            let question_id = Id::new();
            state.cold_mut().push_approval(make_approval(
                &run,
                approval_id,
                0,
                "c0",
                decided,
                expired,
                2,
            ));
            state
                .questions
                .insert(question_id, make_question(&run, question_id, 1, "c1", 3));
            assert_eq!(
                classify_resume_with_cold(&state, state.cold(), &state.runs[&run_id]),
                Some(ResumeKind::Resumable(ResumableWait::Question(question_id)))
            );
        }
    }
}
