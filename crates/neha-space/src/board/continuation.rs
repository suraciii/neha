//! The one authoritative decision about what a Board Task does next.
//!
//! A Task settles only through the Run bound to it, but that Run can end while
//! the Subagents it spawned still work, still owe a delivery, or wait for a
//! person. The Task's claim is the chain of Runs the record links with
//! `subagent_parent` (see [`neha_record::state::task_chain`]); every path that can end
//! a binding Run, release a wait, or run out of delivery budget asks this
//! module instead of deciding on its own, so a Task can never be settled early
//! and can never be left claimed with nothing that could settle it.
//!
//! The decision is a pure function of a [`Snapshot`]. The snapshot builder is
//! the only reader of Hot state, the projection, and the batch being
//! committed; the reactor, startup recovery, and the delivery queue all build
//! their snapshot here.

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha::record::{
    Author, ControlAnswer, EventDraft, EventKind, RunOrigin, RunStatus, RunStopCause,
    RunWaitReason, TaskState, TaskStateChanged, TaskTransitionSource,
};

use neha_record::state::task_chain::{self, Relation, TaskChain};
use neha_record::state::{RunView, SharedState, State, TaskView};
use neha_record::store::background::BackgroundProcessStatus;
use neha_record_sql::store::StoreError;
use neha_record_sql::store::read::PendingDeliveryQuery;

/// What one Task does now that its bound Run is no longer active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Move `claimed` to `blocked` because a participant asks a person.
    Block,
    /// Move `blocked` back to `claimed`, keeping the binding.
    Claim,
    /// Bind the Task to the delivery Run that will settle it.
    Bind(Id),
    /// Settle the Task.
    Settle {
        /// The state the Task ends in.
        state: TaskState,
        /// Why, for a settlement a reader has to understand.
        reason: Option<String>,
    },
}

/// What the continuation decision may read about one Task.
///
/// A snapshot is taken from one consistent view: Hot state, the SQL projection,
/// and the batch being committed. `ending` carries the Runs the batch makes
/// terminal, because Hot state still shows them active.
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    /// The Task and its claim chain.
    pub(crate) chain: TaskChain,
    /// The bound Run's status; `None` when the record no longer holds it.
    pub(crate) bound: Option<RunStatus>,
    /// Why the bound Run was stopped, when this batch stopped it.
    pub(crate) bound_stop_cause: Option<RunStopCause>,
    /// `W`: a participant still waits for a person this batch does not answer.
    pub(crate) waiting: bool,
    /// `C`: the claim still has a queued, running, or waiting child (a live
    /// Subagent or a running `notify_on_exit` background process on this Task).
    pub(crate) active_children: usize,
    /// `U`: successful or failed child results of the claim still undelivered.
    pub(crate) undelivered: usize,
    /// `D`: the one same-batch delivery Run that continues this claim.
    pub(crate) delivery: Option<Id>,
    /// `P`: a queued `ProcessEvent` wake linked to this claim ready to bind.
    pub(crate) process_wake: Option<Id>,
    /// The automatic wake-up budget is spent, with its configured limit.
    pub(crate) budget_exhausted: Option<u32>,
    /// Whether the claim walk read every Run it needed.
    pub(crate) resolved: bool,
    /// Whether the binding Run (or a participant of the claim) hit an expired
    /// confirmation or prompt.
    pub(crate) expired_wait: bool,
    /// Whether schema 81 writes (`InProgress`, unbound `Blocked`, `source`)
    /// are allowed right now. False during a PostgreSQL rolling upgrade.
    pub(crate) honest_writable: bool,
}

impl Snapshot {
    /// The Task's current state.
    #[must_use]
    pub(crate) fn state(&self) -> TaskState {
        self.chain.task.state
    }
}

/// The batch facts Hot state does not hold yet.
#[derive(Clone, Debug, Default)]
pub(crate) struct Batch {
    /// Runs this batch makes terminal, with the status the batch records.
    pub(crate) ending: HashMap<Id, RunStatus>,
    /// Why a Run this batch ends was stopped, when it was a User Stop.
    pub(crate) stop_causes: HashMap<Id, Option<RunStopCause>>,
    /// Runs this batch queues, in record order.
    pub(crate) queued: Vec<QueuedRun>,
    /// Runs this batch starts.
    pub(crate) started: HashSet<Id>,
    /// Runs whose wait this batch answers.
    pub(crate) answered: HashSet<Id>,
    /// Runs this batch makes ask a person, still unanswered.
    pub(crate) requested: HashSet<Id>,
    /// Finished child results this batch consumes.
    pub(crate) consumed: HashSet<Id>,
}

/// One Run a batch queues, and what the record says about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueuedRun {
    /// The queueing Run.
    pub(crate) run: Id,
    /// The Conversation it works.
    pub(crate) chat: Id,
    /// The Thread it works.
    pub(crate) thread: Id,
    /// The Bot that works it.
    pub(crate) bot: Id,
    /// The User it acts for.
    pub(crate) acting: Option<Id>,
    /// Where it came from.
    pub(crate) origin: RunOrigin,
    /// The Subagent it works for, when it works one.
    pub(crate) subagent: Option<Id>,
    /// The parent Run the record links it to.
    pub(crate) subagent_parent: Option<Id>,
}

/// The reason a Task fails when its automatic wake-up budget is spent.
#[must_use]
pub(crate) fn budget_reason(limit: u32) -> String {
    format!("the Task used all {limit} automatic Subagent wake-ups without a delivered result")
}

/// Decides the steps one bound Task takes.
///
/// Authoritative settlement order (checked by `formal_models.rs`; see
/// `specs/messaging/board.md` for the top-level settlement principle):
///
/// 1. A claim that cannot be read completely settles nothing: every answer
///    below would rest on a guess.
/// 2. A binding Run that failed, was stopped, or is gone ends the claim. A
///    person's unanswered card cannot keep a Task alive whose Run will never
///    read the answer: the cascade ends the waiting participant with the Task.
/// 3. A participant that still waits for a person keeps (or makes) the Task
///    `blocked`, and no delivery is queued over that wait.
/// 4. A binding Run still working (including an answered wait about to resume,
///    and a passive Take control pause) keeps the claim.
/// 5. A binding Run that succeeded lets the claim finish: a queued delivery
///    Run takes the binding, an undelivered or live child keeps the claim, and
///    only then does the Task complete.
#[must_use]
pub(crate) fn steps(snapshot: &Snapshot) -> Vec<Step> {
    if !snapshot.resolved {
        // The claim could not be read to its start. Settling or rebinding on a
        // partial claim would hand the Task to a Run that may not own it.
        return Vec::new();
    }
    // A paused Task waits for the User. Continuation, scheduler, and automatic
    // wakes never settle or rebind it; only the User's reply in its Thread or
    // an explicit state change resumes it.
    if snapshot.state() == TaskState::Paused {
        return Vec::new();
    }
    // Termination outranks every human wait. A stop, a failure, or a binding
    // the record no longer holds ends the claim while children still wait:
    // their cards close with the cascade instead of staying answerable for a
    // Task that already settled.
    let ended = match snapshot.bound {
        Some(RunStatus::Failed) => settle(TaskState::Failed, None),
        // A User Stop pauses the Task. The batch's settlement cascade ends
        // every other live participant of the claim in the same transaction,
        // so no other Run remains active when the pause commits. Every other
        // stopped Run, and a binding the record no longer holds, returns the
        // Task to the Board instead of keeping a dead claim.
        Some(RunStatus::Cancelled) if snapshot.bound_stop_cause == Some(RunStopCause::UserStop) => {
            settle(TaskState::Paused, None)
        }
        Some(RunStatus::Cancelled) | None => settle(TaskState::Ready, None),
        // A Run still working, or one that succeeded, continues below.
        Some(
            RunStatus::Queued | RunStatus::Running | RunStatus::Waiting | RunStatus::Succeeded,
        ) => Vec::new(),
    };
    if !ended.is_empty() {
        return ended;
    }
    if snapshot.waiting {
        let mut steps = Vec::new();
        if snapshot.state() == TaskState::Claimed {
            steps.push(Step::Block);
        }
        return steps;
    }
    let claim = |steps: &mut Vec<Step>| {
        if snapshot.state() == TaskState::Blocked {
            steps.push(Step::Claim);
        }
    };
    let still_working = matches!(
        snapshot.bound,
        Some(RunStatus::Queued | RunStatus::Running | RunStatus::Waiting)
    );
    if still_working {
        let mut steps = Vec::new();
        claim(&mut steps);
        return steps;
    }
    // The binding Run succeeded: only a success continues the claim through
    // its remaining child work.
    // A verified delivery Run continues this claim only while the chain still
    // owes an undelivered result; otherwise the delivery Run would become the
    // binding with nothing to settle.
    if let Some(delivery) = snapshot.delivery
        && snapshot.undelivered > 0
    {
        let mut steps = Vec::new();
        claim(&mut steps);
        steps.push(Step::Bind(delivery));
        return steps;
    }
    if snapshot.undelivered > 0
        && let Some(limit) = snapshot.budget_exhausted
    {
        return settle(TaskState::Failed, Some(budget_reason(limit)));
    }
    if let Some(wake) = snapshot.process_wake {
        let mut steps = Vec::new();
        claim(&mut steps);
        steps.push(Step::Bind(wake));
        return steps;
    }
    if snapshot.undelivered > 0 {
        // Keep the claim and wake the delivery pump: it queues the Run that
        // reads the remaining results.
        let mut steps = Vec::new();
        claim(&mut steps);
        return steps;
    }
    if snapshot.active_children > 0 {
        let mut steps = Vec::new();
        claim(&mut steps);
        return steps;
    }
    // A binding Run that succeeded without explicit completion settles into
    // the silent between-Runs state; only an expired confirmation turns it
    // into an unbound `blocked` Task that asks the person to reply.
    let settle_state = if snapshot.expired_wait {
        TaskState::Blocked
    } else {
        TaskState::InProgress
    };
    if !snapshot.honest_writable {
        return Vec::new();
    }
    let mut steps = Vec::new();
    claim(&mut steps);
    steps.push(Step::Settle {
        state: settle_state,
        reason: snapshot
            .expired_wait
            .then(|| EXPIRED_WAIT_REASON.to_owned()),
    });
    steps
}

/// The reason an expired confirmation leaves on a Task that falls back to an
/// unbound `blocked` state.
pub(crate) const EXPIRED_WAIT_REASON: &str = "confirmation expired; reply to resume";

/// Steps that settle a Task, passing through `claimed` when the Task is
/// `blocked` and only a completion needs the intermediate claim.
fn settle(state: TaskState, reason: Option<String>) -> Vec<Step> {
    vec![Step::Settle { state, reason }]
}

/// Whether a bound Task stays `blocked` through a batch although the batch
/// released its binding Run's own wait.
///
/// A reader written before the reactor (an N-1 Pod during a rolling upgrade)
/// projects a wait release of a binding Run as `blocked` back to `claimed` for
/// records written before the reactor existed. That older reader sees Hot
/// state only, so it cannot know that a child of an earlier claim Run still
/// waits. The reactor read the whole claim, so its decision is the one the
/// record keeps and [`hold_draft`] writes after the batch.
#[must_use]
pub(crate) fn stays_blocked(snapshot: &Snapshot) -> bool {
    snapshot.state() == TaskState::Blocked && (snapshot.waiting || !snapshot.resolved)
}

/// The explicit record that keeps a `blocked` Task blocked, binding included.
///
/// The state repeats what the Task already holds, which is what makes the
/// record readable as a hold rather than a transition.
pub(crate) fn hold_draft(
    task: &TaskView,
    chain: &TaskChain,
    writable: bool,
) -> Result<EventDraft, StoreError> {
    let bot = task
        .claimed_by
        .ok_or_else(|| StoreError::Corrupt("a bound Task names its Bot".to_owned()))?;
    let binding = chain
        .bound()
        .ok_or_else(|| StoreError::Corrupt("a bound Task names its binding".to_owned()))?;
    bound_change(
        task,
        bot,
        TaskState::Blocked,
        Some(binding),
        None,
        writable.then_some(TaskTransitionSource::Runtime),
    )
}

/// Reads one Task's continuation snapshot.
///
/// Hot state stays authoritative for the Task, its binding, and the claim's
/// live Runs. The projection answers what Hot no longer holds: a binding Run
/// that ended before a restart, the finished children a delivery still owes,
/// and the delivery link of an evicted claim Run.
pub(crate) async fn snapshot(
    store: &dyn neha_record_sql::store::RecordBackend,
    state: &SharedState,
    task: &TaskView,
    batch: &Batch,
    projected: &HashMap<Id, RunStatus>,
) -> Result<Snapshot, neha_record_sql::store::StoreError> {
    let chain = task_chain::resolve(&store.reader(), state, task).await?;
    let binding = chain.bound().or(task.active_run);
    let waiting_candidates: Vec<Id> = {
        let state = state.read().map_err(|_| {
            neha_record_sql::store::StoreError::Corrupt("the Space state is locked".to_owned())
        })?;
        chain
            .claim
            .iter()
            .chain(chain.children.iter())
            .copied()
            .chain(
                state
                    .runs
                    .values()
                    .filter(|run| chain.continues_claim(run))
                    .map(|run| run.id),
            )
            .filter(|run| !batch.answered.contains(run) && !batch.ending.contains_key(run))
            .filter(|run| {
                state.runs.get(run).is_some_and(|view| {
                    view.status == RunStatus::Waiting
                        && (view.approval.is_some() || view.vault_request.is_some())
                })
            })
            .collect()
    };
    let (latest_approvals, vault_requests) = if waiting_candidates.is_empty() {
        (HashMap::new(), HashMap::new())
    } else {
        let reader = store.reader();
        let approvals = reader
            .latest_approvals_for_runs(&waiting_candidates)
            .await?;
        let requests = reader.vault_requests_for_runs(&waiting_candidates).await?;
        let mut by_id = HashMap::with_capacity(requests.len());
        for request in requests {
            by_id.insert(request.request, request);
        }
        (approvals, by_id)
    };
    let hot = {
        let state = state.read().map_err(|_| {
            neha_record_sql::store::StoreError::Corrupt("the Space state is locked".to_owned())
        })?;
        let (bound, bound_stop_cause) = binding
            .map(|run| {
                let from_batch = batch.ending.get(&run).copied();
                let status = from_batch
                    .or_else(|| state.runs.get(&run).map(|run| run.status))
                    .or_else(|| projected.get(&run).copied());
                let cause = from_batch.and_then(|_| batch.stop_causes.get(&run).copied().flatten());
                (status, cause)
            })
            .unwrap_or((None, None));
        let waiting = claim_waits(&state, &chain, batch, &latest_approvals, &vault_requests);
        let active_children = claim_children(&state, &chain, batch);
        (bound, bound_stop_cause, waiting, active_children)
    };
    // A binding that ended before this batch lives only in the projection. One
    // point read answers it; startup passes the batch it already read.
    let (bound, bound_stop_cause) = match (hot.0, binding) {
        (None, Some(run)) => (
            store.reader().run_by_id(run).await?.map(|run| run.status),
            None,
        ),
        (bound, _) => (bound, hot.1),
    };
    let delivery = delivery_candidate(task, &chain, batch);
    let undelivered = undelivered_results(store, state, &chain, batch).await?;
    let active_background = active_background_processes(store, task, &chain).await?;
    // Only a succeeded binding can settle into an expired-wait `blocked`; other
    // statuses never read this fact, so skip the three projection reads.
    let expired_wait = if bound == Some(RunStatus::Succeeded) {
        claim_expired_waits(store, state, &chain).await?
    } else {
        false
    };
    let honest_writable = store.task_status_honesty_writable().await?;
    let process_wake = {
        let state = state.read().map_err(|_| {
            neha_record_sql::store::StoreError::Corrupt("the Space state is locked".to_owned())
        })?;
        process_wake_candidate(&state, task, &chain, batch, hot.3 == 0 && undelivered == 0)
    };
    Ok(Snapshot {
        resolved: chain.is_complete(),
        chain,
        bound,
        bound_stop_cause,
        waiting: hot.2,
        active_children: hot.3.saturating_add(active_background),
        undelivered,
        delivery,
        process_wake,
        budget_exhausted: None,
        expired_wait,
        honest_writable,
    })
}

/// Whether any participant of the claim hit an expired Approval, Question, or
/// Credential request.
async fn claim_expired_waits(
    store: &dyn neha_record_sql::store::RecordBackend,
    state: &SharedState,
    chain: &TaskChain,
) -> Result<bool, neha_record_sql::store::StoreError> {
    let run_ids: Vec<Id> = {
        let state = state.read().map_err(|_| {
            neha_record_sql::store::StoreError::Corrupt("the Space state is locked".to_owned())
        })?;
        chain
            .claim
            .iter()
            .chain(chain.children.iter())
            .copied()
            .chain(
                state
                    .runs
                    .values()
                    .filter(|run| chain.continues_claim(run))
                    .map(|run| run.id),
            )
            .collect()
    };
    if run_ids.is_empty() {
        return Ok(false);
    }
    {
        let state = state.read().map_err(|_| {
            neha_record_sql::store::StoreError::Corrupt("the Space state is locked".to_owned())
        })?;
        if state
            .questions
            .values()
            .any(|question| run_ids.contains(&question.run) && question.expired)
        {
            return Ok(true);
        }
    }
    let reader = store.reader();
    let questions = reader.questions_for_runs(&run_ids).await?;
    if questions.iter().any(|question| question.expired) {
        return Ok(true);
    }
    let approvals = reader.latest_approvals_for_runs(&run_ids).await?;
    if approvals.values().any(|approval| approval.expired) {
        return Ok(true);
    }
    let vault_requests = reader.vault_requests_for_runs(&run_ids).await?;
    Ok(vault_requests.iter().any(|request| request.expired))
}

/// `W`: whether a participant still waits for a person the batch has not
/// answered.
fn claim_waits(
    state: &State,
    chain: &TaskChain,
    batch: &Batch,
    latest_approvals: &HashMap<Id, neha_record::state::ApprovalView>,
    vault_requests: &HashMap<Id, neha_record::state::VaultRequestView>,
) -> bool {
    let waits = batch
        .requested
        .iter()
        .copied()
        .filter(|run| participant(state, chain, *run))
        .any(|run| !batch.answered.contains(&run));
    if waits {
        return true;
    }
    for run in chain
        .claim
        .iter()
        .chain(chain.children.iter())
        .copied()
        .chain(
            state
                .runs
                .values()
                .filter(|run| chain.continues_claim(run))
                .map(|run| run.id),
        )
    {
        if batch.answered.contains(&run) || batch.ending.contains_key(&run) {
            continue;
        }
        if let Some(run) = state.runs.get(&run)
            && human_wait(state, run, latest_approvals, vault_requests)
        {
            return true;
        }
    }
    false
}

/// Whether one finished request still asks a person.
fn human_wait(
    state: &State,
    run: &RunView,
    latest_approvals: &HashMap<Id, neha_record::state::ApprovalView>,
    vault_requests: &HashMap<Id, neha_record::state::VaultRequestView>,
) -> bool {
    if run.status != RunStatus::Waiting {
        return false;
    }
    // An accepted Take control request keeps the run parked on the person
    // until control ends: the wait converts to a hold on the screen and stays a
    // person's decision. A passive Take control pause carries no request and
    // does not count.
    if let Some(wait) = &run.waiting {
        match (wait.reason, wait.answer) {
            (RunWaitReason::ControlRequest, Some(ControlAnswer::NotNow)) => return false,
            (RunWaitReason::ControlRequest, _) => return true,
            (RunWaitReason::Control, Some(ControlAnswer::TakeControl)) => return true,
            (RunWaitReason::Control, _) => return false,
        }
    }
    if run.approval.is_some_and(|approval| {
        latest_approvals.get(&run.id).is_some_and(|view| {
            view.approval == approval && view.decided.is_none() && !view.expired
        })
    }) {
        return true;
    }
    if run.question.is_some_and(|question| {
        state
            .questions
            .get(&question)
            .is_some_and(|view| view.pending())
    }) {
        return true;
    }
    run.vault_request.is_some_and(|request| {
        vault_requests
            .get(&request)
            .is_some_and(|view| view.pending())
    })
}

/// `C`: how many children of the claim are still queued, running, or waiting.
fn claim_children(state: &State, chain: &TaskChain, batch: &Batch) -> usize {
    let mut children = chain
        .children
        .iter()
        .filter(|run| !batch.ending.contains_key(run))
        .filter(|run| {
            state
                .runs
                .get(run)
                .is_some_and(|run| run.status.is_active())
        })
        .count();
    children += batch
        .queued
        .iter()
        .filter(|queued| queued.origin == RunOrigin::Subagent)
        .filter(|queued| {
            queued
                .subagent_parent
                .is_some_and(|parent| chain.is_claim(parent))
        })
        .filter(|queued| !batch.ending.contains_key(&queued.run))
        .count();
    children
}

/// `D`: the one same-batch delivery Run the record verifies as continuing the
/// claim.
///
/// A delivery Run continues exactly the binding Run it names, for the Task's
/// Bot, Acting User, Conversation, and Thread. Two candidates are an ambiguous
/// record, so neither may take the binding.
fn delivery_candidate(task: &TaskView, chain: &TaskChain, batch: &Batch) -> Option<Id> {
    let binding = chain.bound()?;
    let acting = chain.acting();
    let mut candidates = batch
        .queued
        .iter()
        .filter(|queued| queued.origin == RunOrigin::SubagentDelivery)
        .filter(|queued| queued.subagent_parent == Some(binding))
        .filter(|queued| queued.chat == task.group && queued.thread == task.thread)
        .filter(|queued| task.claimed_by == Some(queued.bot))
        .filter(|queued| acting.is_none_or(|acting| queued.acting == Some(acting)))
        .filter(|queued| !batch.ending.contains_key(&queued.run));
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first.run)
}

/// Running `notify_on_exit` background processes that belong to this Task's
/// Thread, Bot, and Acting User.
///
/// While at least one such process is running, the Task stays `claimed` until
/// its exit wake settles the claim instead of completing the moment the start
/// Run returns.
async fn active_background_processes(
    store: &dyn neha_record_sql::store::RecordBackend,
    task: &TaskView,
    chain: &TaskChain,
) -> Result<usize, StoreError> {
    let Some(bot) = task.claimed_by else {
        return Ok(0);
    };
    let acting = chain.acting();
    let rows = store.background_processes_for_bot(bot).await?;
    let active_processes = rows
        .into_iter()
        .filter(|row| {
            row.status == BackgroundProcessStatus::Running
                && row.notify_on_exit
                && row.chat_id == task.group
                && row.thread_id.unwrap_or(row.origin_message_id) == task.thread
                && acting.is_none_or(|acting| row.acting_user_id == acting)
        })
        .count();
    let pending_wakes = store
        .pending_deferred_wakes_for_scope(task.group, Some(task.thread))
        .await?
        .into_iter()
        .filter(|row| row.bot_id == bot && acting.is_none_or(|acting| row.acting_user_id == acting))
        .count();
    Ok(active_processes.saturating_add(pending_wakes))
}

/// `P`: the earliest queued `ProcessEvent` wake that continues this claim.
///
/// Checks both the incoming batch (when the wake arrives after the binding Run
/// succeeded) and Hot `state.runs` (when a fast process exited and queued its
/// wake while the binding Run was still running). Prefers a direct successor
/// of the current binding; falls back to an earlier queued sibling linked to
/// an ancestor claim Run only once no Subagent work of the current binding
/// remains.
fn process_wake_candidate(
    state: &State,
    task: &TaskView,
    chain: &TaskChain,
    batch: &Batch,
    allow_ancestor_wake: bool,
) -> Option<Id> {
    let binding = chain.bound()?;
    let acting = chain.acting();
    let find = |match_parent: &dyn Fn(Id) -> bool| -> Option<Id> {
        let hot = state
            .runs
            .values()
            .filter(|run| run.origin == RunOrigin::ProcessEvent)
            .filter(|run| run.status.is_active())
            .filter(|run| !batch.ending.contains_key(&run.id))
            .filter(|run| run.subagent_parent.is_some_and(match_parent))
            .filter(|run| {
                run.chat == task.group
                    && run.thread_id.unwrap_or(run.message) == task.thread
                    && task.claimed_by == Some(run.bot)
                    && acting.is_none_or(|acting| run.acting == acting)
            })
            .min_by_key(|run| run.seq)
            .map(|run| run.id);
        if hot.is_some() {
            return hot;
        }
        batch
            .queued
            .iter()
            .filter(|queued| queued.origin == RunOrigin::ProcessEvent)
            .filter(|queued| queued.subagent_parent.is_some_and(match_parent))
            .filter(|queued| {
                queued.chat == task.group
                    && queued.thread == task.thread
                    && task.claimed_by == Some(queued.bot)
                    && acting.is_none_or(|acting| queued.acting == Some(acting))
            })
            .filter(|queued| !batch.ending.contains_key(&queued.run))
            .map(|queued| queued.run)
            .next()
    };
    find(&|parent| parent == binding).or_else(|| {
        allow_ancestor_wake
            .then(|| find(&|parent| parent != binding && chain.is_claim(parent)))
            .flatten()
    })
}

/// `U`: the claim's finished child results nobody delivered yet.
async fn undelivered_results(
    store: &dyn neha_record_sql::store::RecordBackend,
    state: &SharedState,
    chain: &TaskChain,
    batch: &Batch,
) -> Result<usize, neha_record_sql::store::StoreError> {
    let mut children = HashSet::new();
    let (Some(bot), Some(acting)) = (chain.task.claimed_by, chain.acting()) else {
        return Ok(0);
    };
    let pending = store
        .reader()
        .pending_deliveries(PendingDeliveryQuery {
            bot,
            chat: Some(chain.task.group),
            acting: Some(acting),
            cancelled: false,
        })
        .await?;
    for child in pending {
        if child.delivered || batch.consumed.contains(&child.id) {
            continue;
        }
        if child
            .subagent_parent
            .is_some_and(|parent| chain.is_claim(parent))
        {
            children.insert(child.id);
        }
    }
    // A child ending in this batch has no projected row yet.
    {
        let state = state.read().map_err(|_| {
            neha_record_sql::store::StoreError::Corrupt("the Space state is locked".to_owned())
        })?;
        for (run, status) in &batch.ending {
            if !matches!(status, RunStatus::Succeeded | RunStatus::Failed) {
                continue;
            }
            if batch.consumed.contains(run) {
                continue;
            }
            if let Some(child) = state.runs.get(run)
                && child.subagent.is_some()
                && child
                    .subagent_parent
                    .is_some_and(|parent| chain.is_claim(parent))
            {
                children.insert(*run);
            }
        }
    }
    Ok(children.len())
}

/// Whether one Run belongs to the claim, from the facts the batch adds.
fn participant(state: &State, chain: &TaskChain, run: Id) -> bool {
    if chain.is_claim(run) || chain.is_child(run) {
        return true;
    }
    state
        .runs
        .get(&run)
        .is_some_and(|run| chain.continues_claim(run) || chain.relation(run) != Relation::Foreign)
}

/// Whether a Task in this state still owns a binding Run.
#[must_use]
pub(crate) fn is_bound(state: TaskState) -> bool {
    task_chain::is_bound(state)
}

/// Turns continuation steps into the Task events that carry them.
///
/// The reactor and the delivery queue both use this builder, so a step means
/// the same record whether a Run event or the wake-up budget decided it.
pub(crate) fn drafts(
    task: &TaskView,
    steps: &[Step],
    writable: bool,
) -> Result<Vec<EventDraft>, neha_record_sql::store::StoreError> {
    let Some(bot) = task.claimed_by else {
        return Ok(Vec::new());
    };
    let source = writable.then_some(TaskTransitionSource::Runtime);
    let mut drafts = Vec::new();
    for step in steps {
        let draft = match step {
            Step::Block => {
                bound_change(task, bot, TaskState::Blocked, task.active_run, None, source)?
            }
            Step::Claim => {
                bound_change(task, bot, TaskState::Claimed, task.active_run, None, source)?
            }
            Step::Bind(run) => {
                bound_change(task, bot, TaskState::Claimed, Some(*run), None, source)?
            }
            Step::Settle { state, reason } => {
                bound_change(task, bot, *state, None, reason.clone(), source)?
            }
        };
        drafts.push(draft);
    }
    Ok(drafts)
}

/// Builds one `neha.task.state_changed` draft for a Task transition.
fn bound_change(
    task: &TaskView,
    bot: Id,
    state: TaskState,
    run: Option<Id>,
    reason: Option<String>,
    source: Option<TaskTransitionSource>,
) -> Result<EventDraft, neha_record_sql::store::StoreError> {
    let bound = is_bound(state) && run.is_some();
    // A User Stop pauses the Task; name the User as the source even though the
    // reactor writes the Bot-authored transition.
    let source = if state == TaskState::Paused {
        Some(TaskTransitionSource::User)
    } else {
        source
    };
    let data = serde_json::to_value(TaskStateChanged {
        task: task.task,
        state,
        run: bound.then_some(run).flatten(),
        bot: bound.then_some(bot),
        by: task.owner,
        reason,
        source,
    })
    .map_err(|error| neha_record_sql::store::StoreError::Corrupt(error.to_string()))?;
    let version = if state == TaskState::Paused { 3 } else { 1 };
    Ok(
        EventDraft::new(EventKind::TaskStateChanged, Author::Bot(bot), data)
            .at_version(version)
            .acting(task.owner),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::seq::Seq;
    use neha::time::Timestamp;

    /// One Run of a Task's claim or of a Subagent it spawned.
    fn run(seq: i64, origin: RunOrigin, parent: Option<Id>, subagent: bool) -> RunView {
        let mut run = crate::commands::fixtures::run_view(None);
        run.seq = Seq::from_i64(seq).unwrap();
        run.origin = origin;
        run.subagent_parent = parent;
        run.subagent = subagent.then(Id::new);
        run
    }

    /// One Run that works for the same Bot, User, and Thread as `scope`.
    fn run_like(
        seq: i64,
        origin: RunOrigin,
        parent: Option<Id>,
        subagent: bool,
        scope: &RunView,
    ) -> RunView {
        let mut run = run(seq, origin, parent, subagent);
        run.chat = scope.chat;
        run.bot = scope.bot;
        run.acting = scope.acting;
        run.message = scope.message;
        run
    }

    /// A Task whose Thread, Bot, and binding match `binding`.
    fn task(binding: &RunView, state: TaskState) -> TaskView {
        TaskView {
            task: Id::new(),
            group: binding.chat,
            root_message: binding.message,
            origin_message: None,
            external_taint: None,
            thread: binding.message,
            title: None,
            owner: binding.acting,
            assignee: Some(binding.bot),
            tags: Vec::new(),
            needs: Vec::new(),
            state,
            active_run: Some(binding.id),
            claimed_by: Some(binding.bot),
            created: Timestamp::UNIX_EPOCH,
            changed_seq: Seq::ZERO,
            state_reason: None,
            state_history: None,
            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
        }
    }

    /// The snapshot of one Task whose claim is complete and has nothing left
    /// but a child that still waits for a person.
    fn snapshot_with(
        state: &State,
        task: &TaskView,
        bound: Option<RunStatus>,
        waiting: bool,
    ) -> Snapshot {
        Snapshot {
            chain: state.task_chain(task),
            bound,
            bound_stop_cause: None,
            waiting,
            active_children: 1,
            undelivered: 0,
            delivery: None,
            process_wake: None,
            budget_exhausted: None,
            resolved: true,
            expired_wait: false,
            honest_writable: true,
        }
    }

    /// A Task blocked on its child's card, with the binding's end to decide on.
    fn blocked_on_a_child() -> (State, TaskView) {
        let mut state = State::default();
        let binding = run(1, RunOrigin::BoardTask, None, false);
        let mut child = run_like(2, RunOrigin::Subagent, Some(binding.id), true, &binding);
        child.status = RunStatus::Waiting;
        let task = task(&binding, TaskState::Blocked);
        let binding_id = binding.id;
        state.runs.insert(binding_id, binding);
        state.runs.insert(child.id, child);
        (state, task)
    }

    #[test]
    fn termination_outranks_a_participants_human_wait() {
        for (bound, expected) in [
            (RunStatus::Failed, TaskState::Failed),
            (RunStatus::Cancelled, TaskState::Ready),
        ] {
            let (state, task) = blocked_on_a_child();
            let snapshot = snapshot_with(&state, &task, Some(bound), true);
            assert_eq!(
                steps(&snapshot),
                vec![Step::Settle {
                    state: expected,
                    reason: None
                }],
                "a {bound:?} binding settles the Task although a child still waits"
            );
        }

        // A binding the record no longer holds is dead: the Task returns to
        // the Board with the same priority.
        let (state, task) = blocked_on_a_child();
        let snapshot = snapshot_with(&state, &task, None, true);
        assert_eq!(
            steps(&snapshot),
            vec![Step::Settle {
                state: TaskState::Ready,
                reason: None,
            }],
            "a dead binding releases a Task whose child still waits"
        );
    }

    #[test]
    fn a_user_stopped_binding_always_pauses_the_task() {
        let (state, task) = blocked_on_a_child();
        let base = Snapshot {
            chain: state.task_chain(&task),
            bound: Some(RunStatus::Cancelled),
            bound_stop_cause: Some(RunStopCause::UserStop),
            waiting: false,
            active_children: 0,
            undelivered: 0,
            delivery: None,
            process_wake: None,
            budget_exhausted: None,
            resolved: true,
            expired_wait: false,
            honest_writable: true,
        };
        let cases = [
            ("no other claim work", base.clone()),
            (
                "a waiting participant",
                Snapshot {
                    waiting: true,
                    ..base.clone()
                },
            ),
            (
                "an active child",
                Snapshot {
                    active_children: 1,
                    ..base.clone()
                },
            ),
            (
                "an undelivered result",
                Snapshot {
                    undelivered: 1,
                    ..base.clone()
                },
            ),
            (
                "a queued delivery",
                Snapshot {
                    delivery: Some(Id::new()),
                    ..base.clone()
                },
            ),
            (
                "a queued process wake",
                Snapshot {
                    process_wake: Some(Id::new()),
                    ..base.clone()
                },
            ),
        ];
        for (label, snapshot) in cases {
            assert_eq!(
                steps(&snapshot),
                vec![Step::Settle {
                    state: TaskState::Paused,
                    reason: None,
                }],
                "a User Stop pauses the Task even with {label}"
            );
        }

        let other_cancel = Snapshot {
            bound_stop_cause: None,
            ..base
        };
        assert_eq!(
            steps(&other_cancel),
            vec![Step::Settle {
                state: TaskState::Ready,
                reason: None,
            }],
            "another cancellation still returns the Task to the Board"
        );
    }

    #[test]
    fn a_live_binding_still_waits_for_the_person() {
        for bound in [RunStatus::Queued, RunStatus::Running, RunStatus::Waiting] {
            let (state, task) = blocked_on_a_child();
            let snapshot = snapshot_with(&state, &task, Some(bound), true);
            assert!(
                steps(&snapshot).is_empty(),
                "a {bound:?} binding keeps a blocked Task blocked"
            );

            let claimed = TaskView {
                state: TaskState::Claimed,
                ..task.clone()
            };
            let snapshot = snapshot_with(&state, &claimed, Some(bound), true);
            assert_eq!(
                steps(&snapshot),
                vec![Step::Block],
                "a {bound:?} binding blocks a claimed Task on its child's card"
            );
        }

        // Only a success keeps the claim while the person has not answered.
        let (state, task) = blocked_on_a_child();
        let snapshot = snapshot_with(&state, &task, Some(RunStatus::Succeeded), true);
        assert!(steps(&snapshot).is_empty());
    }

    #[test]
    fn a_paused_task_is_never_auto_settled() {
        let (state, mut task) = blocked_on_a_child();
        task.state = TaskState::Paused;
        task.active_run = None;
        task.claimed_by = None;
        let snapshot = snapshot_with(&state, &task, None, true);
        assert!(
            steps(&snapshot).is_empty(),
            "only an explicit state change may resume a paused Task"
        );
    }

    #[test]
    fn a_succeeded_claim_settles_in_progress_and_never_completes() {
        let mut state = State::default();
        let binding = run(1, RunOrigin::BoardTask, None, false);
        let task = task(&binding, TaskState::Claimed);
        state.runs.insert(binding.id, binding);
        let snapshot = Snapshot {
            chain: state.task_chain(&task),
            bound: Some(RunStatus::Succeeded),
            bound_stop_cause: None,
            waiting: false,
            active_children: 0,
            undelivered: 0,
            delivery: None,
            process_wake: None,
            budget_exhausted: None,
            resolved: true,
            expired_wait: false,
            honest_writable: true,
        };
        assert_eq!(
            steps(&snapshot),
            vec![Step::Settle {
                state: TaskState::InProgress,
                reason: None,
            }]
        );
        // A bound Blocked Task passes through Claim first.
        let blocked = TaskView {
            state: TaskState::Blocked,
            ..task.clone()
        };
        let blocked_snapshot = Snapshot {
            chain: state.task_chain(&blocked),
            ..snapshot.clone()
        };
        assert_eq!(
            steps(&blocked_snapshot),
            vec![
                Step::Claim,
                Step::Settle {
                    state: TaskState::InProgress,
                    reason: None,
                }
            ]
        );
    }

    #[test]
    fn an_expired_confirmation_settles_blocked_and_never_completes() {
        let mut state = State::default();
        let binding = run(1, RunOrigin::BoardTask, None, false);
        let task = task(&binding, TaskState::Claimed);
        let binding_id = binding.id;
        let binding_bot = binding.bot;
        let binding_acting = binding.acting;
        state.runs.insert(binding.id, binding);
        let snapshot = Snapshot {
            chain: state.task_chain(&task),
            bound: Some(RunStatus::Succeeded),
            bound_stop_cause: None,
            waiting: false,
            active_children: 0,
            undelivered: 0,
            delivery: None,
            process_wake: None,
            budget_exhausted: None,
            resolved: true,
            expired_wait: true,
            honest_writable: true,
        };
        assert_eq!(
            steps(&snapshot),
            vec![Step::Settle {
                state: TaskState::Blocked,
                reason: Some(EXPIRED_WAIT_REASON.to_owned()),
            }]
        );
        // Drafts carry the runtime source and no binding for an unbound Blocked.
        let drafts = drafts(&task, &steps(&snapshot), true).unwrap();
        let value = &drafts[0].data;
        assert_eq!(value["state"], "blocked");
        assert_eq!(value["source"], "runtime");
        assert!(value.get("run").is_none());
        assert!(
            value.get("bot").is_none(),
            "an unbound blocked Task names no Bot: {value}"
        );
        // The draft really applies to a replayed record and settles unbound.
        let owner = binding_acting;
        let bot = binding_bot;
        let group = task.group;
        let thread = task.thread;
        let mut replay = neha_record::state::ReplayState::default();
        let mut apply = |seq: i64, kind: EventKind, author: Author, data: serde_json::Value| {
            replay
                .apply(&neha::record::Event {
                    seq: Seq::from_i64(seq).unwrap(),
                    kind,
                    version: 1,
                    at: Timestamp::UNIX_EPOCH,
                    author,
                    acting: None,
                    command: None,
                    data,
                })
                .unwrap();
        };
        apply(
            1,
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
        );
        apply(
            2,
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Launch"}),
        );
        apply(
            3,
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": thread, "chat": group, "text": "root"}),
        );
        apply(
            4,
            EventKind::TaskCreated,
            Author::User(owner),
            serde_json::json!({
                "task": task.task,
                "group": group,
                "root_message": thread,
                "owner": owner,
                "state": "ready",
            }),
        );
        apply(
            5,
            EventKind::TaskStateChanged,
            Author::Bot(bot),
            serde_json::json!({
                "task": task.task,
                "state": "claimed",
                "run": binding_id,
                "bot": bot,
                "by": owner,
            }),
        );
        replay
            .apply(&neha::record::Event {
                seq: Seq::from_i64(6).unwrap(),
                kind: drafts[0].kind,
                version: drafts[0].version,
                at: Timestamp::UNIX_EPOCH,
                author: drafts[0].author,
                acting: drafts[0].acting,
                command: None,
                data: drafts[0].data.clone(),
            })
            .expect("the expired-wait settlement applies to the record");
        let settled = replay.task(task.task).expect("the Task exists");
        assert_eq!(settled.state, TaskState::Blocked);
        assert_eq!(settled.active_run, None);
        assert_eq!(settled.claimed_by, None);
        assert_eq!(settled.state_reason.as_deref(), Some(EXPIRED_WAIT_REASON));
        let last = settled.state_history.as_ref().unwrap().last().unwrap();
        assert_eq!(last.from, Some(TaskState::Claimed));
        assert_eq!(last.to, TaskState::Blocked);
        assert_eq!(last.source, TaskTransitionSource::Runtime);
        assert_eq!(last.actor, None);
        // During a rolling upgrade (schema 80 readers) the continuation waits.
        assert!(
            steps(&Snapshot {
                honest_writable: false,
                ..snapshot
            })
            .is_empty()
        );
    }

    #[test]
    fn an_unreadable_claim_settles_nothing() {
        let (state, task) = blocked_on_a_child();
        let mut snapshot = snapshot_with(&state, &task, Some(RunStatus::Failed), true);
        snapshot.resolved = false;
        assert!(
            steps(&snapshot).is_empty(),
            "a partial claim proves neither the binding nor the cascade"
        );
    }

    #[test]
    fn a_queued_process_wake_binds_a_succeeded_claim_even_while_other_work_runs() {
        let mut state = State::default();
        let binding = run(1, RunOrigin::BoardTask, None, false);
        let task = task(&binding, TaskState::Claimed);
        let wake = Id::new();
        state.runs.insert(binding.id, binding);
        let snapshot = Snapshot {
            chain: state.task_chain(&task),
            bound: Some(RunStatus::Succeeded),
            bound_stop_cause: None,
            waiting: false,
            active_children: 1,
            undelivered: 0,
            delivery: None,
            process_wake: Some(wake),
            budget_exhausted: None,
            resolved: true,
            expired_wait: false,
            honest_writable: true,
        };
        assert_eq!(steps(&snapshot), vec![Step::Bind(wake)]);

        let blocked = TaskView {
            state: TaskState::Blocked,
            ..task
        };
        let blocked_snapshot = Snapshot {
            chain: state.task_chain(&blocked),
            ..snapshot
        };
        assert_eq!(
            steps(&blocked_snapshot),
            vec![Step::Claim, Step::Bind(wake)]
        );
    }
}

#[cfg(test)]
mod proptests {
    use neha::id::Id;
    use neha::record::{RunStatus, RunStopCause, TaskState};
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use neha_record::state::{State, TaskView};

    use super::{Snapshot, Step, stays_blocked, steps};

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 256,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_005b),
            ..ProptestConfig::default()
        }
    }

    fn bound_status() -> impl Strategy<Value = Option<RunStatus>> {
        prop_oneof![
            Just(None),
            Just(Some(RunStatus::Queued)),
            Just(Some(RunStatus::Running)),
            Just(Some(RunStatus::Waiting)),
            Just(Some(RunStatus::Succeeded)),
            Just(Some(RunStatus::Failed)),
            Just(Some(RunStatus::Cancelled)),
        ]
    }

    fn task_state() -> impl Strategy<Value = TaskState> {
        prop_oneof![Just(TaskState::Claimed), Just(TaskState::Blocked)]
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn continuation_steps_enforce_board_settlement_laws(
            state_kind in task_state(),
            bound in bound_status(),
            waiting in any::<bool>(),
            active_children in 0_usize..=4,
            undelivered in 0_usize..=4,
            has_delivery in any::<bool>(),
            has_process_wake in any::<bool>(),
            budget_exhausted in prop::option::of(1_u32..=10),
            resolved in any::<bool>(),
            user_stopped in any::<bool>(),
        ) {
            let state = State::default();
            let active_run = Id::new();
            let bot = Id::new();
            let root_message = Id::new();
            let task = TaskView {
                task: Id::new(),
                group: Id::new(),
                root_message,
                origin_message: None,
                external_taint: None,
                thread: root_message,
                title: None,
                owner: Id::new(),
                assignee: Some(bot),
                tags: Vec::new(),
                needs: Vec::new(),
                state: state_kind,
                claimed_by: Some(bot),
                active_run: Some(active_run),
                created: neha::time::Timestamp::UNIX_EPOCH,
                changed_seq: neha::seq::Seq::ZERO,
                state_reason: None,
                state_history: None,
                archived_at: None,
                state_changed_at: None,
                work_plan_summary: None,
            };
            let delivery = has_delivery.then(Id::new);
            let process_wake = has_process_wake.then(Id::new);
            let stop_cause = (bound == Some(RunStatus::Cancelled) && user_stopped)
                .then_some(RunStopCause::UserStop);
            let snapshot = Snapshot {
                chain: state.task_chain(&task),
                bound,
                bound_stop_cause: stop_cause,
                waiting,
                active_children,
                undelivered,
                delivery,
                process_wake,
                budget_exhausted,
                resolved,
                expired_wait: false,
                honest_writable: true,
            };
            let result = steps(&snapshot);

            // Law 1: an unreadable/incomplete claim NEVER settles, blocks, or rebinds.
            if !resolved {
                prop_assert!(result.is_empty());
                if state_kind == TaskState::Blocked {
                    prop_assert!(stays_blocked(&snapshot));
                }
                return Ok(());
            }

            // Law 2: failed/cancelled/missing binding outranks human waits and settles immediately.
            match bound {
                Some(RunStatus::Failed) => {
                    prop_assert_eq!(result, vec![Step::Settle { state: TaskState::Failed, reason: None }]);
                    return Ok(());
                }
                Some(RunStatus::Cancelled) | None => {
                    let expected = if bound == Some(RunStatus::Cancelled) && user_stopped {
                        TaskState::Paused
                    } else {
                        TaskState::Ready
                    };
                    prop_assert_eq!(result, vec![Step::Settle { state: expected, reason: None }]);
                    return Ok(());
                }
                _ => {}
            }

            // Law 3: any human wait blocks/holds the Task and NEVER settles or binds a delivery.
            if waiting {
                prop_assert!(
                    !result.iter().any(|s| matches!(s, Step::Settle { .. } | Step::Bind(_))),
                    "waiting task must not settle or bind"
                );
                if state_kind == TaskState::Claimed {
                    prop_assert_eq!(result, vec![Step::Block]);
                } else {
                    prop_assert!(result.is_empty());
                    prop_assert!(stays_blocked(&snapshot));
                }
                return Ok(());
            }

            // Law 4: a live binding Run never settles or binds another Run.
            if matches!(bound, Some(RunStatus::Queued | RunStatus::Running | RunStatus::Waiting)) {
                prop_assert!(
                    !result.iter().any(|s| matches!(s, Step::Settle { .. } | Step::Bind(_))),
                    "waiting task must not settle or bind"
                );
                return Ok(());
            }

            // Law 5: a succeeded binding NEVER settles Completed; it settles
            // InProgress (or an unbound Blocked on an expired wait), binds a
            // verified delivery ahead of budget exhaustion when `undelivered > 0`,
            // fails with a reason when delivery budget is exhausted, and binds a
            // queued process wake otherwise.
            let settles_completed = result.iter().any(|s| matches!(s, Step::Settle { state: TaskState::Completed, .. }));
            prop_assert!(!settles_completed, "continuation must never settle Completed");
            let settles_honest = result.iter().any(|s| matches!(
                s,
                Step::Settle { state: TaskState::InProgress, .. }
                    | Step::Settle { state: TaskState::Blocked, .. }
            ));
            let binds_delivery = result.iter().any(|s| matches!(s, Step::Bind(_)));
            if let Some(d) = delivery
                && undelivered > 0
            {
                prop_assert!(
                    result.contains(&Step::Bind(d)),
                    "verified delivery must bind ahead of budget exhaustion"
                );
                prop_assert!(!settles_honest);
                if state_kind == TaskState::Blocked {
                    prop_assert_eq!(result.first(), Some(&Step::Claim));
                }
            } else if undelivered > 0 && budget_exhausted.is_some() {
                prop_assert!(
                    matches!(
                        result.as_slice(),
                        [Step::Settle {
                            state: TaskState::Failed,
                            reason: Some(_),
                        }]
                    ),
                    "exhausted delivery budget with undelivered work must settle Failed with a reason"
                );
            } else if let Some(wake) = process_wake {
                prop_assert!(result.contains(&Step::Bind(wake)));
                prop_assert!(!settles_honest);
                if state_kind == TaskState::Blocked {
                    prop_assert_eq!(result.first(), Some(&Step::Claim));
                }
            } else if undelivered > 0 {
                prop_assert!(!settles_honest);
                prop_assert!(!binds_delivery);
            } else if active_children > 0 {
                prop_assert!(
                    !settles_honest,
                    "premature settle with active_children={}, undelivered={}",
                    active_children,
                    undelivered
                );
                prop_assert!(!binds_delivery);
            } else {
                prop_assert!(
                    result.iter().any(|s| matches!(s, Step::Settle { state: TaskState::InProgress, .. })),
                    "idle succeeded claim must settle InProgress"
                );
                prop_assert!(!binds_delivery);
                // A Blocked Task must pass through Claim before settling.
                if state_kind == TaskState::Blocked {
                    prop_assert_eq!(result.first(), Some(&Step::Claim));
                }
            }
        }
    }
}
