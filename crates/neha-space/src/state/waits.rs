//! Single authoritative owner of Run wait, resume, and expiry rules.
//!
//! A Run waits on at most one request at a time: an Approval, a Question, a
//! Credential request, or a screen control/takeover wait. Both the full
//! projection ([`RunView`] in [`State`]) and the compact wakeup index
//! ([`RunWaitState`] in [`super::WakeupState`]) execute [`transition`] through
//! [`WaitSlots`] so both state machines enforce the exact same lifecycle rules.
//!
//! A saved Credential request whose tool result (`neha.vault.answered`) has not
//! landed yet is tracked separately as [`PendingVaultAnswer`] rather than as an
//! [`ActiveWait`]: `VaultSaved` returns the Run to `Running`, and a screen wait
//! (`RunWaiting`) may overlap before `VaultAnswered` clears that request.

use std::time::Duration;

use neha::id::Id;
use neha::record::{
    Author, Event, EventDraft, EventKind, RunOrigin, RunResumeReason, RunStatus, RunWaitReason,
    TakeoverAnswer,
};
use neha::time::Timestamp;

use super::{
    AFTER_CONTROL_NOTE, RunView, RunWaitView, State, TAKEOVER_DECLINED_NOTE, VaultRequestView,
};

/// The one active wait a Run is parked on, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActiveWait {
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

/// A saved Credential request whose Run has resumed (`Running`) and whose
/// `neha.vault.answered` tool result has not yet been recorded.
///
/// Kept separate from [`ActiveWait`] so a later wait (such as `RunWaiting`)
/// can overlap between `VaultSaved` and `VaultAnswered` without losing the
/// request identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingVaultAnswer {
    pub(crate) request: Id,
    pub(crate) step: u32,
    pub(crate) call: String,
}

/// Compact wait state stored in [`super::WakeupState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunWaitState {
    pub(crate) status: RunStatus,
    pub(crate) active: Option<ActiveWait>,
    pub(crate) pending_vault_answer: Option<PendingVaultAnswer>,
}

impl RunWaitState {
    /// Creates an empty wait state for a freshly queued or started Run.
    #[must_use]
    pub(crate) const fn new(status: RunStatus) -> Self {
        Self {
            status,
            active: None,
            pending_vault_answer: None,
        }
    }

    /// Projects the compact wait state of one [`RunView`] from full [`State`].
    #[must_use]
    pub(crate) fn from_run(run: &RunView, state: &State) -> Self {
        let pending_vault_answer = run
            .vault_request
            .and_then(|request| state.vault_requests.get(&request))
            .map(|request| PendingVaultAnswer {
                request: request.request,
                step: request.step,
                call: request.call.clone(),
            });
        let active = if let Some(id) = run.approval {
            Some(ActiveWait::Approval(id))
        } else if let Some(id) = run.question {
            Some(ActiveWait::Question(id))
        } else if let Some(wait) = &run.waiting {
            Some(ActiveWait::Screen(wait.clone()))
        } else if run.status == RunStatus::Waiting
            && let Some(id) = run.vault_request
            && state
                .vault_requests
                .get(&id)
                .is_none_or(VaultRequestView::pending)
        {
            Some(ActiveWait::VaultRequest(id))
        } else {
            None
        };
        Self {
            status: run.status,
            active,
            pending_vault_answer,
        }
    }
}

/// Shared wait-slot surface implemented by [`RunView`] and [`RunWaitState`].
///
/// Keeping [`RunView`]'s existing wire-serialized fields untouched preserves
/// exact `RunView` JSON, TypeScript wire types, snapshots, and `proj_runs`
/// layout while executing one authoritative transition function.
pub(crate) trait WaitSlots {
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

impl WaitSlots for RunWaitState {
    fn status(&self) -> RunStatus {
        self.status
    }

    fn set_status(&mut self, status: RunStatus) {
        self.status = status;
    }

    fn active_wait(&self) -> Option<ActiveWait> {
        self.active.clone()
    }

    fn set_active_wait(&mut self, wait: Option<ActiveWait>) {
        self.active = wait;
    }

    fn set_pending_vault_answer(&mut self, pending: Option<PendingVaultAnswer>) {
        self.pending_vault_answer = pending;
    }

    fn clear_pending_vault_answer_by_request(&mut self, request: Id) {
        if self
            .pending_vault_answer
            .as_ref()
            .is_some_and(|pending| pending.request == request)
        {
            self.pending_vault_answer = None;
        }
    }

    fn clear_pending_vault_answer_by_call(&mut self, request: Option<Id>, step: u32, call: &str) {
        if self.pending_vault_answer.as_ref().is_some_and(|pending| {
            pending.step == step
                && pending.call == call
                && request.is_none_or(|id| pending.request == id)
        }) {
            self.pending_vault_answer = None;
        }
    }

    fn clear_all_waits(&mut self) {
        self.active = None;
        self.pending_vault_answer = None;
    }
}

/// Every wait-lifecycle transition applied to a Run's wait slots.
pub(crate) enum WaitTransition<'a> {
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
    /// `neha.vault.declined`: clear the Credential wait and pending answer while
    /// holding the declined half-state (`status` unchanged for same-tx failure).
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
        answer: Option<TakeoverAnswer>,
        request: Option<Id>,
    },
    /// `neha.run.resumed`: close a matching screen wait and return to `Running`.
    ScreenResume(RunResumeReason),
    /// `neha.run.finished`: move to a terminal status and clear every wait slot.
    Finish(RunStatus),
}

/// Returns whether a Run's status permits entering a request wait
/// (`ApprovalRequested`, `QuestionRequested`, or `VaultRequested`).
#[must_use]
pub(crate) const fn can_enter_request_status(status: RunStatus) -> bool {
    matches!(status, RunStatus::Queued | RunStatus::Running)
}

/// Executes one authoritative Run wait-state transition.
///
/// Validation runs completely before any slot mutates so a rejected event
/// leaves `slots` unchanged.
pub(crate) fn transition<W: WaitSlots>(
    slots: &mut W,
    event: WaitTransition<'_>,
) -> Result<(), String> {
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
            let terminal = matches!(
                slots.status(),
                RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
            );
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
            // Declined half-state: clears the wait and pending-answer slot
            // while leaving `status` unchanged (`Waiting` until the same-tx
            // `RunFinished(Failed)`, or terminal on a late decline).
            if slots.active_wait() == Some(ActiveWait::VaultRequest(request)) {
                slots.set_active_wait(None);
            }
            slots.clear_pending_vault_answer_by_request(request);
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
                })));
                slots.set_status(RunStatus::Waiting);
            }
            Some(TakeoverAnswer::NotNow) => {
                let Some(ActiveWait::Screen(mut waiting)) = slots.active_wait() else {
                    return Err("a declined takeover answers a request".to_owned());
                };
                if waiting.reason != RunWaitReason::Takeover
                    || waiting.answer == Some(TakeoverAnswer::NotNow)
                {
                    return Err("only an answered takeover request is declined".to_owned());
                }
                if waiting.request != request {
                    return Err("a decline answers the request it names".to_owned());
                }
                waiting.answer = Some(TakeoverAnswer::NotNow);
                slots.set_active_wait(Some(ActiveWait::Screen(waiting)));
                slots.set_status(RunStatus::Running);
            }
            Some(TakeoverAnswer::TakeControl) => {
                if reason == RunWaitReason::Control {
                    let Some(ActiveWait::Screen(mut waiting)) = slots.active_wait() else {
                        return Err("an accepted takeover answers a request".to_owned());
                    };
                    if waiting.reason != RunWaitReason::Takeover
                        || waiting.answer == Some(TakeoverAnswer::NotNow)
                    {
                        return Err(
                            "only an accepted takeover becomes a wait for control".to_owned()
                        );
                    }
                    if waiting.request != request {
                        return Err("a claim names the request it answers".to_owned());
                    }
                    waiting.reason = RunWaitReason::Control;
                    waiting.text = None;
                    waiting.answer = Some(TakeoverAnswer::TakeControl);
                    slots.set_active_wait(Some(ActiveWait::Screen(waiting)));
                    slots.set_status(RunStatus::Waiting);
                } else {
                    let Some(ActiveWait::Screen(mut waiting)) = slots.active_wait() else {
                        return Err("an accepted takeover answers a request".to_owned());
                    };
                    if waiting.reason != RunWaitReason::Takeover || waiting.answer.is_some() {
                        return Err("only an unanswered takeover request is accepted".to_owned());
                    }
                    if waiting.request != request {
                        return Err("an answer names the request it answers".to_owned());
                    }
                    waiting.answer = Some(TakeoverAnswer::TakeControl);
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
                RunResumeReason::TakeoverAccepted => {
                    waiting.reason == RunWaitReason::Control
                        && waiting.answer == Some(TakeoverAnswer::TakeControl)
                }
                RunResumeReason::TakeoverDeclined => {
                    waiting.reason == RunWaitReason::Takeover
                        && waiting.answer == Some(TakeoverAnswer::NotNow)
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
pub(crate) enum ResumableWait {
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
pub(crate) enum ResumeKind {
    /// Ready to continue a settled Approval, Question, or Credential request.
    Resumable(ResumableWait),
    /// Ready to recover from an interruption or ended screen wait.
    Recovering,
    /// Sitting in the denied-Approval half-state (`status == Waiting`, latest
    /// Approval denied) and ready for `fail_denied_run`.
    Denied,
}

/// Returns the settled request wait a `Running` Run can resume from, if any.
#[must_use]
fn resumable_wait(state: &State, run: &RunView) -> Option<ResumableWait> {
    if run.status != RunStatus::Running {
        return None;
    }
    if let Some(request) = state.resumable_vault_request(run.id) {
        return Some(ResumableWait::VaultRequest(request.request));
    }
    if let Some(question) = state.resumable_question(run.id) {
        return Some(ResumableWait::Question(question.question));
    }
    state.latest_approval(run.id).and_then(|approval| {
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
        ready.then_some(ResumableWait::Approval(approval.approval))
    })
}

/// Returns whether this Space start (or a screen resume) marked `run` as
/// recovering.
#[must_use]
pub(crate) fn is_recovering(state: &State, run: &RunView) -> bool {
    run.status == RunStatus::Running && state.recovered_runs.contains(&run.id)
}

/// Returns whether `run` sits in the denied-Approval half-state awaiting failure.
#[must_use]
fn is_denied(state: &State, run: &RunView) -> bool {
    // Only the card the Run still waits on may end it. A denial resumed its
    // Run, so a later Question keeps its wait and is not this half-state.
    let Some(waiting) = run.approval else {
        return false;
    };
    run.status == RunStatus::Waiting
        && state
            .latest_approval(run.id)
            .is_some_and(|approval| approval.approval == waiting && approval.decided == Some(false))
}

/// Single authoritative classifier for how a Run continues on its Bot's pump.
///
/// `Resumable` takes precedence over `Recovering`, matching
/// `commands/runs/recovery.rs` dispatch order.
#[must_use]
pub(crate) fn classify_resume(state: &State, run: &RunView) -> Option<ResumeKind> {
    if let Some(wait) = resumable_wait(state, run) {
        return Some(ResumeKind::Resumable(wait));
    }
    if is_recovering(state, run) {
        return Some(ResumeKind::Recovering);
    }
    if is_denied(state, run) {
        return Some(ResumeKind::Denied);
    }
    None
}

/// Returns whether `run` is ready to resume from a settled Approval, Question,
/// or Credential request (`ResumeKind::Resumable`).
#[must_use]
pub(crate) fn is_resumable(state: &State, run: &RunView) -> bool {
    matches!(classify_resume(state, run), Some(ResumeKind::Resumable(_)))
}

/// Returns whether `run` is ready to continue on its pump via either
/// `prepare_resume` (`Resumable`) or `prepare_recovery` (`Recovering`).
#[must_use]
pub(crate) fn ready_to_resume(state: &State, run: &RunView) -> bool {
    matches!(
        classify_resume(state, run),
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
pub(crate) fn startup_screen_resume(run: &RunView) -> Option<(RunResumeReason, &'static str)> {
    let waiting = run.waiting.as_ref()?;
    match waiting.reason {
        RunWaitReason::Control => Some((
            if waiting.answer == Some(TakeoverAnswer::TakeControl) {
                RunResumeReason::TakeoverAccepted
            } else {
                RunResumeReason::Control
            },
            AFTER_CONTROL_NOTE,
        )),
        RunWaitReason::Takeover => (waiting.answer == Some(TakeoverAnswer::NotNow))
            .then_some((RunResumeReason::TakeoverDeclined, TAKEOVER_DECLINED_NOTE)),
    }
}

/// Returns whether a Run left unfinished by a prior Space process needs startup
/// recovery.
///
/// Runs classified as [`ResumeKind::Resumable`] continue directly through the
/// normal pump's `prepare_resume` path and are skipped by startup recovery.
#[must_use]
pub(crate) fn needs_startup_recovery(state: &State, run: &RunView) -> bool {
    !is_resumable(state, run)
        && (run.status == RunStatus::Running || startup_screen_resume(run).is_some())
}

/// Every waiting request kind that can carry an unattended expiry deadline.
///
/// Unifies the expiry scheduler and [`super::WakeupState`] behind one
/// exhaustive enum so no caller duplicates the 3-way dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum ExpirableWait {
    /// A pending Approval card.
    Approval(Id),
    /// A pending Credential request card.
    Credential(Id),
    /// A pending Question card.
    Question(Id),
}

/// Projection metadata for one expirable waiting request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExpirableWaitMeta {
    pub(crate) wait: ExpirableWait,
    pub(crate) run: Id,
    pub(crate) bot: Id,
    pub(crate) acting: Id,
    pub(crate) expires_at: Option<Timestamp>,
}

impl ExpirableWaitMeta {
    /// Returns the request identifier.
    #[must_use]
    pub(crate) const fn id(&self) -> Id {
        self.wait.request_id()
    }

    /// Returns the Run this request belongs to.
    #[must_use]
    pub(crate) const fn run(&self) -> Id {
        self.run
    }

    /// Returns the Bot whose gate protects this request.
    #[must_use]
    pub(crate) const fn bot(&self) -> Id {
        self.bot
    }

    /// Builds the expiry EventDraft that settles this due request.
    #[must_use]
    pub(crate) fn expiry_draft(self) -> EventDraft {
        self.wait.expiry_draft(self.run, self.bot, self.acting)
    }

    /// Returns the deterministic idempotency command ID for expiring this request.
    #[must_use]
    pub(crate) fn expiry_command(self) -> Id {
        self.wait.expiry_command()
    }
}

impl ExpirableWait {
    /// Returns the request identifier carried by this wait.
    #[must_use]
    pub(crate) const fn request_id(self) -> Id {
        match self {
            Self::Approval(id) | Self::Credential(id) | Self::Question(id) => id,
        }
    }

    /// Returns the EventKind recorded when this wait expires.
    #[must_use]
    pub(crate) const fn expiry_event_kind(self) -> EventKind {
        match self {
            Self::Approval(_) => EventKind::ApprovalExpired,
            Self::Credential(_) => EventKind::CredentialExpired,
            Self::Question(_) => EventKind::QuestionExpired,
        }
    }

    /// Returns the JSON payload field name for this wait's request ID.
    #[must_use]
    pub(crate) const fn payload_key(self) -> &'static str {
        match self {
            Self::Approval(_) => "approval",
            Self::Credential(_) => "request",
            Self::Question(_) => "question",
        }
    }

    /// Extracts an expirable wait from a request-opening Event, when applicable.
    #[must_use]
    pub(crate) fn from_request_event(event: &Event) -> Option<Self> {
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
    pub(crate) fn matches_active_wait(self, active: Option<&ActiveWait>) -> bool {
        match (self, active) {
            (Self::Approval(id), Some(ActiveWait::Approval(active))) => id == *active,
            (Self::Credential(id), Some(ActiveWait::VaultRequest(active))) => id == *active,
            (Self::Question(id), Some(ActiveWait::Question(active))) => id == *active,
            _ => false,
        }
    }

    /// Looks up the recorded request metadata in `state`, regardless of status.
    #[must_use]
    pub(crate) fn lookup(self, state: &State) -> Option<ExpirableWaitMeta> {
        match self {
            Self::Approval(id) => {
                state
                    .approvals
                    .iter()
                    .find(|view| view.approval == id)
                    .map(|view| ExpirableWaitMeta {
                        wait: self,
                        run: view.run,
                        bot: view.bot,
                        acting: view.acting,
                        expires_at: view.expires_at,
                    })
            }
            Self::Credential(id) => state.vault_requests.get(&id).map(|view| ExpirableWaitMeta {
                wait: self,
                run: view.run,
                bot: view.bot,
                acting: view.acting,
                expires_at: view.expires_at,
            }),
            Self::Question(id) => state.questions.get(&id).map(|view| ExpirableWaitMeta {
                wait: self,
                run: view.run,
                bot: view.bot,
                acting: view.acting,
                expires_at: view.expires_at,
            }),
        }
    }

    /// Returns `(expires_at, meta)` when this request is still pending, its Run
    /// still actively waits on it, and it carries an expiry deadline.
    #[must_use]
    pub(crate) fn pending_deadline(self, state: &State) -> Option<(Timestamp, ExpirableWaitMeta)> {
        match self {
            Self::Approval(id) => {
                let view = state.approvals.iter().find(|view| view.approval == id)?;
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
                let view = state.vault_requests.get(&id)?;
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
    pub(crate) fn all_pending(state: &State) -> Vec<(Timestamp, ExpirableWaitMeta)> {
        let mut due = Vec::new();
        for approval in &state.approvals {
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
        for request in state.vault_requests.values() {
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
        for question in state.questions.values() {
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

    /// Builds the one EventDraft that expires this wait.
    #[must_use]
    pub(crate) fn expiry_draft(self, run: Id, bot: Id, acting: Id) -> EventDraft {
        let data = serde_json::json!({
            self.payload_key(): self.request_id(),
            "run": run,
        });
        EventDraft::new(self.expiry_event_kind(), Author::Bot(bot), data).acting(acting)
    }

    /// Returns the deterministic idempotency command ID for expiring this wait.
    #[must_use]
    pub(crate) fn expiry_command(self) -> Id {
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

fn pending_meta(
    state: &State,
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
    let run_view = state.runs.get(&run)?;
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
pub(crate) fn run_is_attended(state: &State, run: &RunView) -> bool {
    match run.origin {
        RunOrigin::StandingWork | RunOrigin::Subagent | RunOrigin::SubagentDelivery => false,
        RunOrigin::User | RunOrigin::BoardTask => {
            state.attended_runs.contains(&run.id)
                || state
                    .message(run.message, run.chat)
                    .is_some_and(|message| matches!(message.author, Author::User(_)))
        }
    }
}

/// Single authoritative expiry policy deciding whether a Run's requests expire.
///
/// - `RunOrigin::BoardTask` never expires (a blocked Task waits indefinitely).
/// - `RunOrigin::StandingWork`, `Subagent`, and `SubagentDelivery` are always
///   unattended and carry the Space's unattended expiry deadline.
/// - `RunOrigin::User` expires only when its initiating Message was not written
///   by a User (for example, a Bot handoff).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitExpiryPolicy {
    /// Requests wait without an unattended expiry deadline.
    NoExpiry,
    /// Requests expire after the Space's configured unattended period.
    Unattended,
}

impl WaitExpiryPolicy {
    /// Classifies `run`'s request-expiry policy from the projection.
    #[must_use]
    pub(crate) fn for_run(state: &State, run: &RunView) -> Self {
        match run.origin {
            RunOrigin::BoardTask => Self::NoExpiry,
            RunOrigin::StandingWork | RunOrigin::Subagent | RunOrigin::SubagentDelivery => {
                Self::Unattended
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

    /// Computes the deadline for a request made at `now`.
    #[must_use]
    pub(crate) fn deadline(self, now: Timestamp, unattended_expiry: Duration) -> Option<Timestamp> {
        match self {
            Self::NoExpiry => None,
            Self::Unattended => {
                let micros = i64::try_from(unattended_expiry.as_micros()).ok()?;
                Timestamp::from_microseconds(now.as_microseconds().checked_add(micros)?)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use neha::record::{
        ApprovalReason, EventData, QuestionInput, RunOrigin, RunStatus, RunWaitReason,
        TakeoverAnswer,
    };
    use neha::seq::Seq;
    use neha::vault::VaultKind;

    use super::*;
    use crate::state::{
        ApprovalView, MessageView, QuestionView, RunView, State, VaultRequestView, WakeupState,
    };
    use crate::store::Projection as _;

    fn blank_run(status: RunStatus) -> RunView {
        RunView {
            id: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            settles_command: false,
            allow_silent: false,
            origin: RunOrigin::User,
            standing_work: None,
            quiet: false,
            standing_command: None,
            standing_interval: None,
            standing_generation: None,
            standing_scheduled_at: None,
            standing_manual: false,
            standing_instruction: None,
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
            seq: Seq::from_i64(1).unwrap(),
            started: Some(Seq::from_i64(1).unwrap()),
            started_at: Some(Timestamp::UNIX_EPOCH),
            finished_at: None,
            status,
            reply: None,
            usage: None,
            usage_seq: Seq::ZERO,
            error: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            cwd_writable: false,
            once_grant: None,
            computer: None,
            access: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan: Vec::new(),
            waiting: None,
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
                reason: RunWaitReason::Takeover,
                text: Some("Take control".to_owned()),
                answer: None,
                request: Some(id),
            },
        }
    }

    #[test]
    fn opening_any_second_wait_on_an_already_waiting_run_is_rejected_for_every_pair() {
        let all = [Kind::Approval, Kind::Question, Kind::Vault, Kind::Screen];
        for first in all {
            for second in all {
                let first_id = Id::new();
                let second_id = Id::new();

                let mut view = blank_run(RunStatus::Running);
                let mut compact = RunWaitState::new(RunStatus::Running);
                transition(&mut view, enter_event(first, first_id)).unwrap();
                transition(&mut compact, enter_event(first, first_id)).unwrap();
                assert_eq!(view.status, RunStatus::Waiting);
                assert_eq!(compact.status, RunStatus::Waiting);
                assert_eq!(view.active_wait(), compact.active_wait());

                let view_before = view.clone();
                let compact_before = compact.clone();
                let err_view = transition(&mut view, enter_event(second, second_id))
                    .expect_err("second wait must be rejected on RunView");
                let err_compact = transition(&mut compact, enter_event(second, second_id))
                    .expect_err("second wait must be rejected on RunWaitState");
                assert_eq!(
                    err_view, err_compact,
                    "pair ({first:?}, {second:?}) must fail with identical reason"
                );
                assert_eq!(view, view_before, "rejected transition mutates nothing");
                assert_eq!(
                    compact, compact_before,
                    "rejected transition mutates nothing"
                );
            }
        }
    }

    #[test]
    fn half_states_and_unclosed_declined_takeover_reject_new_waits() {
        let all = [Kind::Approval, Kind::Question, Kind::Vault, Kind::Screen];

        // Denied approval half-state (status stays Waiting, approval cleared).
        for second in all {
            let mut view = blank_run(RunStatus::Running);
            let mut compact = RunWaitState::new(RunStatus::Running);
            let approval = Id::new();
            transition(&mut view, WaitTransition::EnterApproval(approval)).unwrap();
            transition(&mut compact, WaitTransition::EnterApproval(approval)).unwrap();
            transition(
                &mut view,
                WaitTransition::DecideApproval {
                    approval,
                    allow: false,
                },
            )
            .unwrap();
            transition(
                &mut compact,
                WaitTransition::DecideApproval {
                    approval,
                    allow: false,
                },
            )
            .unwrap();
            assert_eq!(view.status, RunStatus::Waiting);
            assert_eq!(compact.status, RunStatus::Waiting);
            assert!(view.active_wait().is_none());
            assert!(compact.active_wait().is_none());
            assert_eq!(
                transition(&mut view, enter_event(second, Id::new())),
                transition(&mut compact, enter_event(second, Id::new()))
            );
            assert!(transition(&mut view, enter_event(second, Id::new())).is_err());
        }

        // Declined takeover before RunResumed (status is Running, active screen wait still held).
        for second in all {
            let mut view = blank_run(RunStatus::Running);
            let mut compact = RunWaitState::new(RunStatus::Running);
            let req = Id::new();
            transition(&mut view, enter_event(Kind::Screen, req)).unwrap();
            transition(&mut compact, enter_event(Kind::Screen, req)).unwrap();
            let decline = || WaitTransition::ScreenWait {
                reason: RunWaitReason::Takeover,
                text: None,
                answer: Some(TakeoverAnswer::NotNow),
                request: Some(req),
            };
            transition(&mut view, decline()).unwrap();
            transition(&mut compact, decline()).unwrap();
            assert_eq!(view.status, RunStatus::Running);
            assert_eq!(compact.status, RunStatus::Running);
            assert!(
                transition(&mut view, enter_event(second, Id::new())).is_err(),
                "unclosed declined takeover must reject {second:?}"
            );
            assert!(
                transition(&mut compact, enter_event(second, Id::new())).is_err(),
                "unclosed declined takeover must reject {second:?}"
            );
        }
    }

    #[test]
    fn vault_saved_and_overlapping_screen_wait_behave_identically_in_state_and_wakeup() {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let request = Id::new();
        let takeover = Id::new();
        let mut state = State::default();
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
        let mut wakeup = WakeupState::from_state(&state).unwrap();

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
                    "reason": "takeover",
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
            wakeup.apply_event(&event).unwrap();
            let rebuilt = WakeupState::from_state(&state).unwrap();
            assert_eq!(
                wakeup, rebuilt,
                "incremental WakeupState must match rebuilt State at step {step}"
            );
            if step == 2 {
                // Overlapping screen wait while VaultSaved is still unanswered.
                assert_eq!(state.runs[&run].status, RunStatus::Waiting);
                assert_eq!(state.runs[&run].vault_request, Some(request));
                assert!(state.runs[&run].waiting.is_some());
                assert_eq!(
                    wakeup.vault_request_meta(run),
                    Some((request, 1, "call-vault".to_owned()))
                );
            }
        }
        assert_eq!(state.runs[&run].status, RunStatus::Waiting);
        assert_eq!(state.runs[&run].vault_request, None);
        assert!(state.runs[&run].waiting.is_some());
        assert_eq!(wakeup.vault_request_meta(run), None);
    }

    #[test]
    fn expirable_wait_covers_every_expiring_kind_exhaustively() {
        let mut state = State::default();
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

        state.approvals.push(ApprovalView {
            approval: approval_id,
            run: approval_run.id,
            bot: approval_run.bot,
            computer: Id::new(),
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
            cwd: None,
            path_style: None,
            cautions: Vec::new(),
            decided: None,
            expires_at: Some(deadline),
            expired: false,
            handoff: false,
            seq: Seq::from_i64(2).unwrap(),
        });
        state.vault_requests.insert(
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

        let all = ExpirableWait::all_pending(&state);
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
                .pending_deadline(&state)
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
        let mut state = State::default();
        let user = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let user_msg = Id::new();
        let bot_msg = Id::new();
        for (id, author, seq) in [
            (user_msg, Author::User(user), 1),
            (bot_msg, Author::Bot(bot), 2),
        ] {
            state.messages.push(MessageView {
                id,
                chat,
                author,
                acting: Some(user),
                text: "hi".to_owned(),
                file: None,
                card: None,
                app_context: Vec::new(),
                at: Timestamp::UNIX_EPOCH,
                seq: Seq::from_i64(seq).unwrap(),
                run: None,
                runs: Vec::new(),
                mentions: Vec::new(),
                all_bots: false,
                thread_id: None,
                reply_to: None,
                handoff: None,
                compacted: None,
                compacted_summary: None,
                run_summary: None,
            });
        }

        let make = |origin, message| {
            let mut run = blank_run(RunStatus::Running);
            run.chat = chat;
            run.origin = origin;
            run.message = message;
            run
        };

        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &make(RunOrigin::User, user_msg)),
            WaitExpiryPolicy::NoExpiry
        );
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &make(RunOrigin::User, bot_msg)),
            WaitExpiryPolicy::Unattended
        );
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &make(RunOrigin::User, Id::new())),
            WaitExpiryPolicy::Unattended
        );
        // Hydrated Hot state records attended runs without cold Message history.
        let hydrated_attended = make(RunOrigin::User, Id::new());
        state.attended_runs.insert(hydrated_attended.id);
        assert!(run_is_attended(&state, &hydrated_attended));
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &hydrated_attended),
            WaitExpiryPolicy::NoExpiry
        );
        // BoardTask never carries an unattended expiry regardless of root author.
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &make(RunOrigin::BoardTask, user_msg)),
            WaitExpiryPolicy::NoExpiry
        );
        assert_eq!(
            WaitExpiryPolicy::for_run(&state, &make(RunOrigin::BoardTask, bot_msg)),
            WaitExpiryPolicy::NoExpiry
        );
        for origin in [
            RunOrigin::StandingWork,
            RunOrigin::Subagent,
            RunOrigin::SubagentDelivery,
        ] {
            assert_eq!(
                WaitExpiryPolicy::for_run(&state, &make(origin, user_msg)),
                WaitExpiryPolicy::Unattended
            );
        }
    }

    #[test]
    fn classify_resume_separates_resumable_recovering_and_denied() {
        let mut state = State::default();
        let run = blank_run(RunStatus::Running);
        let run_id = run.id;
        state.runs.insert(run_id, run.clone());

        assert_eq!(classify_resume(&state, &state.runs[&run_id]), None);
        assert!(needs_startup_recovery(&state, &state.runs[&run_id]));

        // Recovered run classifies as Recovering, never Resumable.
        state.mark_recovered(run_id);
        assert_eq!(
            classify_resume(&state, &state.runs[&run_id]),
            Some(ResumeKind::Recovering)
        );
        assert!(!is_resumable(&state, &state.runs[&run_id]));
        assert!(ready_to_resume(&state, &state.runs[&run_id]));

        // Allowed approval takes precedence as Resumable over Recovering and
        // is excluded from startup recovery.
        let approval_id = Id::new();
        state.approvals.push(ApprovalView {
            approval: approval_id,
            run: run_id,
            bot: run.bot,
            computer: Id::new(),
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
            cwd: None,
            path_style: None,
            cautions: Vec::new(),
            decided: Some(true),
            expires_at: None,
            expired: false,
            handoff: false,
            seq: Seq::from_i64(2).unwrap(),
        });
        assert_eq!(
            classify_resume(&state, &state.runs[&run_id]),
            Some(ResumeKind::Resumable(ResumableWait::Approval(approval_id)))
        );
        assert!(!needs_startup_recovery(&state, &state.runs[&run_id]));

        // Denied approval half-state classifies as Denied.
        state.approvals[0].decided = Some(false);
        state.runs.get_mut(&run_id).unwrap().status = RunStatus::Waiting;
        assert_eq!(
            classify_resume(&state, &state.runs[&run_id]),
            Some(ResumeKind::Denied)
        );
        assert!(!ready_to_resume(&state, &state.runs[&run_id]));
        assert!(!needs_startup_recovery(&state, &state.runs[&run_id]));
    }
}
