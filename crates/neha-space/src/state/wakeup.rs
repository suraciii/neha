//! The small projection that owns PostgreSQL's durable wakeup deadline.
//!
//! It keeps only scheduling, occurrence, active-run, expiry, and cascade
//! metadata. Message bodies, Actions, Pages, and other large State payloads
//! never enter this projection.

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha::record::{
    Event, EventData, EventKind, GroupMemberRef, GroupPrincipal, GroupRole, RunOrigin,
    StandingOutcome, StandingTrigger,
};
use neha::time::Timestamp;

use super::standing::{
    added_next_due, apply_schedule_update, finishes_one_time, next_due_after_firing,
};
use super::{RunStatus, State};

/// The wakeup-relevant slice of one Standing Work item.
#[derive(Clone, Debug, PartialEq)]
struct WakeupWork {
    work: Id,
    bot: Id,
    conversation: Id,
    creator: Id,
    trigger: StandingTrigger,
    time_zone: String,
    paused: bool,
    done: bool,
    next_due: Option<Timestamp>,
}

impl WakeupWork {
    fn capture(work: &super::StandingWorkView) -> Self {
        Self {
            work: work.work,
            bot: work.bot,
            conversation: work.conversation,
            creator: work.creator,
            trigger: work.trigger.clone(),
            time_zone: work.time_zone.clone(),
            paused: work.paused,
            done: work.done,
            next_due: work.next_due,
        }
    }
}

/// The wakeup-relevant slice of one Run.
#[derive(Clone, Debug, PartialEq)]
struct WakeupRun {
    chat: Id,
    bot: Id,
    origin: RunOrigin,
    standing_work: Option<Id>,
    quiet: bool,
    standing_scheduled_at: Option<Timestamp>,
    started: bool,
    status: RunStatus,
    approval: Option<Id>,
    vault_request: Option<Id>,
    question: Option<Id>,
}

impl WakeupRun {
    fn capture(run: &super::RunView) -> Self {
        Self {
            chat: run.chat,
            bot: run.bot,
            origin: run.origin,
            standing_work: run.standing_work,
            quiet: run.quiet,
            standing_scheduled_at: run.standing_scheduled_at,
            started: run.started.is_some(),
            status: run.status,
            approval: run.approval,
            vault_request: run.vault_request,
            question: run.question,
        }
    }

    const fn active(&self) -> bool {
        matches!(
            self.status,
            RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
        )
    }
}

/// A pending Approval's expiry metadata.
#[derive(Clone, Debug, PartialEq)]
struct WakeupApproval {
    run: Id,
    bot: Id,
    expires_at: Option<Timestamp>,
    decided: Option<bool>,
    expired: bool,
}

impl WakeupApproval {
    fn capture(approval: &super::ApprovalView) -> Self {
        Self {
            run: approval.run,
            bot: approval.bot,
            expires_at: approval.expires_at,
            decided: approval.decided,
            expired: approval.expired,
        }
    }

    const fn pending(&self) -> bool {
        self.decided.is_none() && !self.expired
    }
}

/// A Vault request's expiry and answer-binding metadata.
#[derive(Clone, Debug, PartialEq)]
struct WakeupVaultRequest {
    run: Id,
    bot: Id,
    step: u32,
    call: String,
    expires_at: Option<Timestamp>,
    saved: bool,
    declined: bool,
    expired: bool,
}

impl WakeupVaultRequest {
    fn capture(request: &super::VaultRequestView) -> Self {
        Self {
            run: request.run,
            bot: request.bot,
            step: request.step,
            call: request.call.clone(),
            expires_at: request.expires_at,
            saved: request.saved,
            declined: request.declined,
            expired: request.expired,
        }
    }

    const fn pending(&self) -> bool {
        !self.saved && !self.declined && !self.expired
    }
}

/// A Question's expiry and answer-binding metadata.
#[derive(Clone, Debug, PartialEq)]
struct WakeupQuestion {
    run: Id,
    expires_at: Option<Timestamp>,
    decided: bool,
    expired: bool,
    closed: bool,
}

impl WakeupQuestion {
    fn capture(question: &super::QuestionView) -> Self {
        Self {
            run: question.run,
            expires_at: question.expires_at,
            decided: question.decision.is_some(),
            expired: question.expired,
            closed: question.closed,
        }
    }

    const fn pending(&self) -> bool {
        !self.decided && !self.expired && !self.closed
    }
}

/// The minimal projection used to compute and maintain the wakeup index.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WakeupState {
    standing_work: HashMap<Id, WakeupWork>,
    firings: HashMap<Id, HashSet<Timestamp>>,
    started_firings: HashMap<Id, Id>,
    runs: HashMap<Id, WakeupRun>,
    approvals: HashMap<Id, WakeupApproval>,
    vault_requests: HashMap<Id, WakeupVaultRequest>,
    questions: HashMap<Id, WakeupQuestion>,
    groups: HashMap<Id, Option<GroupRole>>,
    chats: HashMap<Id, (Id, Id)>,
    standing_work_paused: bool,
}

impl WakeupState {
    /// Captures the wakeup-relevant fields of a full projection.
    pub(crate) fn capture(state: &State) -> Self {
        let standing_work = state
            .standing_work
            .iter()
            .map(|(&work, view)| (work, WakeupWork::capture(view)))
            .collect();
        let mut firings: HashMap<Id, HashSet<Timestamp>> = HashMap::new();
        let mut started_firings = HashMap::new();
        for (&work, history) in &state.standing_firings {
            let scheduled = firings.entry(work).or_default();
            for firing in history {
                scheduled.insert(firing.scheduled_at);
                if let StandingOutcome::Started { run, .. } = firing.outcome
                    && state
                        .runs
                        .get(&run)
                        .is_some_and(|run| WakeupRun::capture(run).active())
                {
                    started_firings.insert(run, work);
                }
            }
        }
        let runs = state
            .runs
            .iter()
            .filter_map(|(&run, view)| {
                let captured = WakeupRun::capture(view);
                let quiet_slot = captured.quiet
                    && captured.standing_work.is_some()
                    && captured.standing_scheduled_at.is_some()
                    && !captured.standing_scheduled_at.is_some_and(|at| {
                        firings
                            .get(&captured.standing_work.expect("checked above"))
                            .is_some_and(|scheduled| scheduled.contains(&at))
                    });
                (captured.active() || quiet_slot).then_some((run, captured))
            })
            .collect();
        let approvals = state
            .approvals
            .iter()
            .filter(|approval| approval.decided.is_none() && !approval.expired)
            .map(|approval| (approval.approval, WakeupApproval::capture(approval)))
            .collect();
        let vault_requests = state
            .vault_requests
            .iter()
            .filter(|(id, request)| {
                request.pending()
                    || state
                        .runs
                        .get(&request.run)
                        .is_some_and(|run| run.vault_request == Some(**id))
            })
            .map(|(&id, request)| (id, WakeupVaultRequest::capture(request)))
            .collect();
        let questions = state
            .questions
            .values()
            .filter(|question| question.pending())
            .map(|question| (question.question, WakeupQuestion::capture(question)))
            .collect();
        let mut wakeup = Self {
            standing_work,
            firings,
            started_firings,
            runs,
            approvals,
            vault_requests,
            questions,
            groups: state
                .groups
                .iter()
                .map(|(&group, view)| (group, view.everyone))
                .collect(),
            chats: state
                .chats
                .iter()
                .map(|(&chat, view)| (chat, (view.owner, view.bot)))
                .collect(),
            standing_work_paused: state.standing_work_paused,
        };
        wakeup.prune();
        wakeup
    }

    /// Applies one event, ignoring kinds that cannot affect the wakeup index.
    ///
    /// Event data and authority are validated before the Record seam. This
    /// projection rejects missing wakeup entities but deliberately does not
    /// duplicate the full State's unrelated validation or payload work.
    pub(crate) fn apply(&mut self, event: &Event) -> Result<(), String> {
        if !Self::affects(event.kind) {
            return Ok(());
        }
        let data = event
            .kind
            .decode(&event.data)
            .map_err(|error| error.to_string())?;
        match data {
            EventData::ChatCreated(data) => {
                if self
                    .chats
                    .insert(data.chat, (data.owner, data.bot))
                    .is_some()
                {
                    return Err("a Chat is created once".to_owned());
                }
            }
            EventData::GroupCreated(data) => {
                if self.groups.insert(data.group, None).is_some() {
                    return Err("a Group is created once".to_owned());
                }
            }
            EventData::GroupDeleted(data) => {
                if self.groups.remove(&data.group).is_none() {
                    return Err("a deleted Group must exist".to_owned());
                }
                for work in self
                    .standing_work
                    .values_mut()
                    .filter(|work| work.conversation == data.group)
                {
                    work.paused = true;
                    work.next_due = None;
                }
            }
            EventData::GroupMemberRemoved(data) => {
                let keeps_post = match data.member {
                    GroupMemberRef::User { .. } => self
                        .groups
                        .get(&data.group)
                        .and_then(|everyone| *everyone)
                        .is_some_and(|role| role.includes(GroupRole::Post)),
                    GroupMemberRef::Bot { .. } => false,
                };
                if !keeps_post {
                    self.pause_work_for(data.group, data.member);
                }
            }
            EventData::GroupGrantSet(data) => {
                let everyone = self
                    .groups
                    .get_mut(&data.group)
                    .ok_or("a Group role belongs to an existing Group")?;
                if data.principal == GroupPrincipal::Everyone {
                    *everyone = Some(data.role);
                }
            }
            EventData::GroupGrantRevoked(data) => {
                let everyone = self
                    .groups
                    .get(&data.group)
                    .copied()
                    .ok_or("a Group role belongs to an existing Group")?;
                match data.principal {
                    GroupPrincipal::Everyone => {
                        self.groups.insert(data.group, None);
                    }
                    GroupPrincipal::User { .. } => {
                        if !everyone.is_some_and(|role| role.includes(GroupRole::Post)) {
                            self.pause_work_for_group(data.group, data.principal);
                        }
                    }
                    GroupPrincipal::Bot { .. } => {
                        self.pause_work_for_group(data.group, data.principal);
                    }
                }
            }
            EventData::UserRemoved(data) => {
                let groups = self.groups.keys().copied().collect::<HashSet<_>>();
                for work in self
                    .standing_work
                    .values_mut()
                    .filter(|work| work.creator == data.user && groups.contains(&work.conversation))
                {
                    work.paused = true;
                    work.next_due = None;
                }
                let chats = self
                    .chats
                    .iter()
                    .filter_map(|(&chat, &(owner, _))| (owner == data.user).then_some(chat))
                    .collect::<HashSet<_>>();
                self.chats.retain(|chat, _| !chats.contains(chat));
                let removed_runs = self
                    .runs
                    .iter()
                    .filter_map(|(&run, view)| chats.contains(&view.chat).then_some(run))
                    .collect::<Vec<_>>();
                self.runs.retain(|run, _| !removed_runs.contains(run));
                self.started_firings
                    .retain(|run, _| !removed_runs.contains(run));
            }
            EventData::SpaceUpdated(data) => {
                let was_paused = self.standing_work_paused;
                self.standing_work_paused = data.standing_work_paused;
                if was_paused && !data.standing_work_paused {
                    for work in self
                        .standing_work
                        .values_mut()
                        .filter(|work| !work.paused && !work.done)
                    {
                        work.next_due =
                            crate::standing::next_due(&work.trigger, event.at, &work.time_zone);
                    }
                }
            }
            EventData::StandingWorkAdded(data) => {
                if self.standing_work.contains_key(&data.work) {
                    return Err("a Standing Work is created once".to_owned());
                }
                let next_due = added_next_due(&data.trigger, event.at, &data.time_zone);
                self.standing_work.insert(
                    data.work,
                    WakeupWork {
                        work: data.work,
                        bot: data.bot,
                        conversation: data.conversation,
                        creator: data.creator,
                        trigger: data.trigger,
                        time_zone: data.time_zone,
                        paused: false,
                        done: false,
                        next_due,
                    },
                );
            }
            EventData::StandingWorkUpdated(data) => {
                let work = self
                    .standing_work
                    .get_mut(&data.work)
                    .ok_or("a Standing Work update names existing work")?;
                apply_schedule_update(
                    &mut work.paused,
                    work.done,
                    &mut work.next_due,
                    &mut work.trigger,
                    &data,
                    event.at,
                    &work.time_zone,
                );
            }
            EventData::StandingWorkRemoved(data) => {
                if self.standing_work.remove(&data.work).is_none() {
                    return Err("a removed Standing Work exists".to_owned());
                }
                self.firings.remove(&data.work);
                self.started_firings.retain(|_, work| *work != data.work);
            }
            EventData::StandingWorkFired(data) => {
                let work = self
                    .standing_work
                    .get(&data.work)
                    .ok_or("a Standing Work firing names existing work")?;
                let next_due = next_due_after_firing(
                    work.next_due,
                    &work.trigger,
                    &work.time_zone,
                    work.paused,
                    work.done,
                    &data,
                );
                if !self
                    .firings
                    .entry(data.work)
                    .or_default()
                    .insert(data.scheduled_at)
                {
                    return Err("a Standing Work occurrence fires once".to_owned());
                }
                if let StandingOutcome::Started { run, .. } = &data.outcome {
                    self.started_firings.insert(*run, data.work);
                }
                self.standing_work
                    .get_mut(&data.work)
                    .expect("checked above")
                    .next_due = next_due;
            }
            EventData::StandingWorkFingerprint(_) | EventData::StandingWorkStopped(_) => {}
            EventData::StandingWorkAutoPaused(data) => {
                let work = self
                    .standing_work
                    .get_mut(&data.work)
                    .ok_or("an auto-paused Standing Work exists")?;
                work.paused = true;
                work.done = false;
                work.next_due = None;
            }
            EventData::BotDeleted(data) => {
                let removed_work = self
                    .standing_work
                    .iter()
                    .filter_map(|(&work, view)| (view.bot == data.bot).then_some(work))
                    .collect::<Vec<_>>();
                self.standing_work.retain(|_, work| work.bot != data.bot);
                let chats = self
                    .chats
                    .iter()
                    .filter_map(|(&chat, &(_, bot))| (bot == data.bot).then_some(chat))
                    .collect::<HashSet<_>>();
                self.chats.retain(|chat, _| !chats.contains(chat));
                self.runs
                    .retain(|_, run| run.bot != data.bot && !chats.contains(&run.chat));
                self.approvals
                    .retain(|_, approval| approval.bot != data.bot);
                self.vault_requests
                    .retain(|_, request| request.bot != data.bot);
                self.started_firings
                    .retain(|_, work| !removed_work.contains(work));
            }
            EventData::RunQueued(data) => {
                if self.runs.contains_key(&data.run) {
                    return Err("a run is queued once".to_owned());
                }
                self.runs.insert(
                    data.run,
                    WakeupRun {
                        chat: data.chat,
                        bot: data.bot,
                        origin: data.origin,
                        standing_work: data.standing_work,
                        quiet: data.quiet,
                        standing_scheduled_at: data.standing_scheduled_at,
                        started: false,
                        status: RunStatus::Queued,
                        approval: None,
                        vault_request: None,
                        question: None,
                    },
                );
            }
            EventData::RunStarted(data) => {
                if let Some(run) = self.runs.get_mut(&data.run) {
                    run.status = RunStatus::Running;
                    run.started = true;
                } else {
                    self.runs.insert(
                        data.run,
                        WakeupRun {
                            chat: data.chat,
                            bot: data.bot,
                            origin: RunOrigin::User,
                            standing_work: None,
                            quiet: false,
                            standing_scheduled_at: None,
                            started: true,
                            status: RunStatus::Running,
                            approval: None,
                            vault_request: None,
                            question: None,
                        },
                    );
                }
            }
            EventData::RunWaiting(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a wait must belong to a started run")?;
                run.status = match &data.answer {
                    Some(neha::record::TakeoverAnswer::NotNow) => RunStatus::Running,
                    _ => RunStatus::Waiting,
                };
            }
            EventData::RunResumed(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a resume must belong to a started run")?;
                run.status = RunStatus::Running;
            }
            EventData::RunFinished(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a finished run must have started")?;
                run.status = data.status;
                run.approval = None;
                run.vault_request = None;
                run.question = None;
                for question in self
                    .questions
                    .values_mut()
                    .filter(|question| question.run == data.run)
                {
                    question.closed = true;
                }
                if let Some(work) = run.standing_work
                    && self.started_firings.get(&data.run) == Some(&work)
                {
                    if let Some(view) = self.standing_work.get_mut(&work)
                        && finishes_one_time(&view.trigger, data.status)
                    {
                        view.done = true;
                        view.paused = false;
                        view.next_due = None;
                    }
                    self.started_firings.remove(&data.run);
                }
            }
            EventData::ApprovalRequested(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("an approval must belong to a started run")?;
                run.status = RunStatus::Waiting;
                run.approval = Some(data.approval);
                self.approvals.insert(
                    data.approval,
                    WakeupApproval {
                        run: data.run,
                        bot: data.bot,
                        expires_at: data.expires_at,
                        decided: None,
                        expired: false,
                    },
                );
            }
            EventData::ApprovalDecided(data) => {
                let approval = self
                    .approvals
                    .get_mut(&data.approval)
                    .ok_or("a decided approval must have been requested")?;
                approval.decided = Some(data.allow);
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a decided approval must belong to a started run")?;
                if run.approval == Some(data.approval) {
                    run.approval = None;
                }
                if data.allow {
                    run.status = RunStatus::Running;
                }
            }
            EventData::ApprovalExpired(data) => {
                let approval = self
                    .approvals
                    .get_mut(&data.approval)
                    .ok_or("an expired approval must have been requested")?;
                approval.expired = true;
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("an expired approval must belong to a started run")?;
                run.approval = None;
                run.status = RunStatus::Running;
            }
            EventData::VaultRequested(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a Vault request must belong to an existing run")?;
                run.status = RunStatus::Waiting;
                run.vault_request = Some(data.request);
                self.vault_requests.insert(
                    data.request,
                    WakeupVaultRequest {
                        run: data.run,
                        bot: data.bot,
                        step: data.step,
                        call: data.call,
                        expires_at: data.expires_at,
                        saved: false,
                        declined: false,
                        expired: false,
                    },
                );
            }
            EventData::VaultSaved(data) => {
                if let Some(request) = data.request {
                    let view = self
                        .vault_requests
                        .get_mut(&request)
                        .ok_or("a Vault save must answer a recorded request")?;
                    view.saved = true;
                    let run = self
                        .runs
                        .get_mut(&view.run)
                        .ok_or("a Vault request must belong to an existing run")?;
                    run.status = RunStatus::Running;
                }
            }
            EventData::VaultAnswered(data) => {
                if let Some((id, _)) = self.vault_requests.iter_mut().find(|(_, request)| {
                    request.run == data.run
                        && request.step == data.step
                        && request.call == data.call
                }) && let Some(run) = self.runs.get_mut(&data.run)
                    && run.vault_request == Some(*id)
                {
                    run.vault_request = None;
                }
            }
            EventData::VaultDeclined(data) => {
                let request = self
                    .vault_requests
                    .get_mut(&data.request)
                    .ok_or("a declined Vault request must exist")?;
                request.declined = true;
                if let Some(run) = self.runs.get_mut(&request.run)
                    && run.vault_request == Some(data.request)
                {
                    run.vault_request = None;
                }
            }
            EventData::CredentialExpired(data) => {
                let request = self
                    .vault_requests
                    .get_mut(&data.request)
                    .ok_or("an expired credential request must exist")?;
                request.expired = true;
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("an expired credential request must belong to a run")?;
                run.vault_request = None;
                run.status = RunStatus::Running;
            }
            EventData::QuestionRequested(data) => {
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a Question must belong to an existing run")?;
                run.status = RunStatus::Waiting;
                run.question = Some(data.question);
                self.questions.insert(
                    data.question,
                    WakeupQuestion {
                        run: data.run,
                        expires_at: data.expires_at,
                        decided: false,
                        expired: false,
                        closed: false,
                    },
                );
            }
            EventData::QuestionDecided(data) => {
                let question = self
                    .questions
                    .get_mut(&data.question)
                    .ok_or("a decided Question must have been requested")?;
                question.decided = true;
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("a decided Question must belong to a run")?;
                run.question = None;
                run.status = RunStatus::Running;
            }
            EventData::QuestionExpired(data) => {
                let question = self
                    .questions
                    .get_mut(&data.question)
                    .ok_or("an expired Question must have been requested")?;
                question.expired = true;
                let run = self
                    .runs
                    .get_mut(&data.run)
                    .ok_or("an expired Question must belong to a run")?;
                run.question = None;
                run.status = RunStatus::Running;
            }
            _ => {}
        }
        self.prune();
        Ok(())
    }

    /// Applies a batch in record order.
    pub(crate) fn apply_batch(&mut self, events: &[Event]) -> Result<(), String> {
        for event in events {
            self.apply(event)?;
        }
        Ok(())
    }

    /// Returns the earliest durable wakeup represented by this projection.
    pub(crate) fn next_at(&self, now: Timestamp) -> Option<Timestamp> {
        self.next_at_with_overdue(now, false)
    }

    /// Returns the cold-migration wakeup, including already-stale queued Runs.
    pub(crate) fn next_at_including_overdue(&self, now: Timestamp) -> Option<Timestamp> {
        self.next_at_with_overdue(now, true)
    }

    fn next_at_with_overdue(&self, now: Timestamp, include_overdue: bool) -> Option<Timestamp> {
        let mut next = self
            .standing_work
            .values()
            .filter(|work| !work.paused && !work.done)
            .filter_map(|work| {
                crate::standing::next_unhandled_with(
                    work.next_due,
                    &work.trigger,
                    &work.time_zone,
                    |at| {
                        self.fired(work.work, at)
                            || self.runs.values().any(|run| {
                                run.quiet
                                    && run.standing_work == Some(work.work)
                                    && run.standing_scheduled_at == Some(at)
                            })
                    },
                )
            })
            .min();
        let mut overdue = false;
        for run in self.runs.values() {
            if run.origin == RunOrigin::StandingWork
                && run.status == RunStatus::Queued
                && !run.started
                && let Some(at) = run.standing_scheduled_at
            {
                let stale = crate::standing::standing_stale_at(at);
                if include_overdue {
                    overdue |= stale <= now;
                    next = Some(next.map_or(stale, |current| current.min(stale)));
                } else if stale > now {
                    next = Some(next.map_or(stale, |current| current.min(stale)));
                }
            }
        }
        for (&id, approval) in &self.approvals {
            if approval.pending()
                && let Some(at) = approval.expires_at
                && self
                    .runs
                    .get(&approval.run)
                    .is_some_and(|run| run.status == RunStatus::Waiting && run.approval == Some(id))
            {
                next = Some(next.map_or(at, |current| current.min(at)));
            }
        }
        for (&id, request) in &self.vault_requests {
            if request.pending()
                && let Some(at) = request.expires_at
                && self.runs.get(&request.run).is_some_and(|run| {
                    run.status == RunStatus::Waiting && run.vault_request == Some(id)
                })
            {
                next = Some(next.map_or(at, |current| current.min(at)));
            }
        }
        for (&id, question) in &self.questions {
            if question.pending()
                && let Some(at) = question.expires_at
                && self
                    .runs
                    .get(&question.run)
                    .is_some_and(|run| run.status == RunStatus::Waiting && run.question == Some(id))
            {
                next = Some(next.map_or(at, |current| current.min(at)));
            }
        }
        if include_overdue && overdue {
            Some(next.map_or(now, |current| current.min(now)))
        } else {
            next
        }
    }

    /// Whether an append must stage this projection before writing the index.
    ///
    /// This match is deliberately exhaustive. A new EventKind cannot be added
    /// without classifying whether it can change wakeup or cascade metadata.
    pub(crate) const fn affects(kind: EventKind) -> bool {
        match kind {
            EventKind::ChatCreated
            | EventKind::GroupCreated
            | EventKind::GroupDeleted
            | EventKind::GroupMemberRemoved
            | EventKind::GroupGrantSet
            | EventKind::GroupGrantRevoked
            | EventKind::UserRemoved
            | EventKind::SpaceUpdated
            | EventKind::BotDeleted
            | EventKind::StandingWorkAdded
            | EventKind::StandingWorkUpdated
            | EventKind::StandingWorkRemoved
            | EventKind::StandingWorkFired
            | EventKind::StandingWorkFingerprint
            | EventKind::StandingWorkAutoPaused
            | EventKind::StandingWorkStopped
            | EventKind::RunQueued
            | EventKind::RunStarted
            | EventKind::RunWaiting
            | EventKind::RunResumed
            | EventKind::RunFinished
            | EventKind::ApprovalRequested
            | EventKind::ApprovalDecided
            | EventKind::ApprovalExpired
            | EventKind::VaultRequested
            | EventKind::VaultSaved
            | EventKind::VaultDeclined
            | EventKind::VaultAnswered
            | EventKind::CredentialExpired
            | EventKind::QuestionRequested
            | EventKind::QuestionDecided
            | EventKind::QuestionExpired => true,
            EventKind::UserJoined
            | EventKind::UserUpdated
            | EventKind::UserTransferred
            | EventKind::InvitationChanged
            | EventKind::SpaceQuotasUpdated
            | EventKind::ProviderAdded
            | EventKind::ProviderModelsUpdated
            | EventKind::ProviderKeyReplaced
            | EventKind::ProviderRemoved
            | EventKind::BotCreated
            | EventKind::BotMoved
            | EventKind::BotUpdated
            | EventKind::BotRenamed
            | EventKind::BotAccessChanged
            | EventKind::ComputerCreated
            | EventKind::ComputerUpdated
            | EventKind::ComputerRenamed
            | EventKind::ComputerDeleted
            | EventKind::GroupMemberAdded
            | EventKind::GroupBotSubscriptionSet
            | EventKind::GroupStateChanged
            | EventKind::GroupBoardSet
            | EventKind::TaskCreated
            | EventKind::TaskUpdated
            | EventKind::TaskStateChanged
            | EventKind::BoardCreated
            | EventKind::BoardUpdated
            | EventKind::BoardDeleted
            | EventKind::MessageAdded
            | EventKind::FileAdded
            | EventKind::PageCreated
            | EventKind::PageSaved
            | EventKind::PageRenamed
            | EventKind::PageAccessChanged
            | EventKind::PageDeleted
            | EventKind::PageTransferred
            | EventKind::PageArchived
            | EventKind::RunContext
            | EventKind::RunAccess
            | EventKind::RunStep
            | EventKind::ActionStarted
            | EventKind::ActionFinished
            | EventKind::RunReply
            | EventKind::RunSteered
            | EventKind::RuleAdded
            | EventKind::RuleRemoved
            | EventKind::SkillAdded
            | EventKind::SkillUpdated
            | EventKind::SkillRemoved
            | EventKind::BotSkillEnabled
            | EventKind::BotSkillDisabled
            | EventKind::McpServerAdded
            | EventKind::McpServerUpdated
            | EventKind::McpServerRemoved
            | EventKind::BotMcpEnabled
            | EventKind::BotMcpDisabled
            | EventKind::PluginInstalled
            | EventKind::PluginUpdated
            | EventKind::PluginRemoved
            | EventKind::PluginEnabled
            | EventKind::PluginDisabled
            | EventKind::PluginReported
            | EventKind::MemoryAdded
            | EventKind::MemoryRemoved
            | EventKind::MemoryAnswered
            | EventKind::ChatCompacted
            | EventKind::RunPlanned
            | EventKind::VaultRemoved
            | EventKind::VaultUsed
            | EventKind::VaultUpdated
            | EventKind::ScreenControl
            | EventKind::NotificationMuted
            | EventKind::UserInFlightMode
            | EventKind::UserPrimaryBotSet => false,
        }
    }

    fn fired(&self, work: Id, at: Timestamp) -> bool {
        self.firings
            .get(&work)
            .is_some_and(|scheduled| scheduled.contains(&at))
    }

    fn pause_work_for(&mut self, group: Id, member: GroupMemberRef) {
        match member {
            GroupMemberRef::User { id } => {
                self.pause_work_for_group(group, GroupPrincipal::User { id });
            }
            GroupMemberRef::Bot { id } => {
                self.pause_work_for_group(group, GroupPrincipal::Bot { id });
            }
        }
    }

    fn pause_work_for_group(&mut self, group: Id, principal: GroupPrincipal) {
        for work in self
            .standing_work
            .values_mut()
            .filter(|work| work.conversation == group)
        {
            let matches = match principal {
                GroupPrincipal::User { id } => work.creator == id,
                GroupPrincipal::Bot { id } => work.bot == id,
                GroupPrincipal::Everyone => false,
            };
            if matches {
                work.paused = true;
                work.next_due = None;
            }
        }
    }

    fn prune(&mut self) {
        let firings = &self.firings;
        self.runs.retain(|_, run| {
            run.active() || Self::quiet_slot_relevant(run, &self.standing_work, firings)
        });
        for (work, scheduled) in &mut self.firings {
            if let Some(view) = self.standing_work.get(work) {
                if let Some(due) = view.next_due {
                    scheduled.retain(|at| *at >= due);
                } else if view.done {
                    scheduled.clear();
                }
            } else {
                scheduled.clear();
            }
        }
        self.firings.retain(|_, scheduled| !scheduled.is_empty());
        let runs = &self.runs;
        self.approvals.retain(|id, approval| {
            approval.pending()
                && runs.get(&approval.run).is_some_and(|run| {
                    run.status == RunStatus::Waiting && run.approval == Some(*id)
                })
        });
        self.vault_requests.retain(|id, request| {
            runs.get(&request.run).is_some_and(|run| {
                run.vault_request == Some(*id)
                    || (request.pending()
                        && run.status == RunStatus::Waiting
                        && run.vault_request == Some(*id))
            })
        });
        self.questions.retain(|id, question| {
            question.pending()
                && runs.get(&question.run).is_some_and(|run| {
                    run.status == RunStatus::Waiting && run.question == Some(*id)
                })
        });
    }

    fn quiet_slot_relevant(
        run: &WakeupRun,
        standing_work: &HashMap<Id, WakeupWork>,
        firings: &HashMap<Id, HashSet<Timestamp>>,
    ) -> bool {
        let Some(work) = run.standing_work else {
            return false;
        };
        let Some(at) = run.standing_scheduled_at else {
            return false;
        };
        standing_work.get(&work).is_some_and(|view| {
            !view.done
                && view.next_due.is_none_or(|due| at >= due)
                && !firings
                    .get(&work)
                    .is_some_and(|scheduled| scheduled.contains(&at))
        })
    }
}
