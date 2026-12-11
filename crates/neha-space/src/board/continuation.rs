//! The one authoritative decision about what a Board Task does next.
//!
//! A Task settles only through the Run bound to it, but that Run can end while
//! Subagents it spawned still work, still owe a delivery, or wait for a person.
//! Every path that can end a binding Run, release a wait, or run out of
//! delivery budget asks this module instead of deciding on its own, so a Task
//! can never be settled early and can never be left claimed with nothing that
//! could settle it.
//!
//! The decision is a pure function of a [`Snapshot`]. The snapshot builder is
//! the only reader of Hot state, the SQL projection, and the batch being
//! committed; the reactor, startup recovery, and the delivery queue all build
//! their snapshot here.

use std::collections::HashMap;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunStatus, TaskState, TaskStateChanged};

use crate::state::{SharedState, TaskView};
use crate::store::Store;
use crate::store::read::PendingDeliveryQuery;

/// What one Task does now that its bound Run is no longer active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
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
    /// The Task's current state; only a bound Task (`claimed` or `blocked`)
    /// asks the question.
    pub(crate) state: TaskState,
    /// The Run bound to the Task.
    pub(crate) active_run: Option<Id>,
    /// The bound Run's status; `None` when the record no longer holds it.
    pub(crate) bound: Option<RunStatus>,
    /// This batch answers the bound Run's wait, so it resumes next.
    pub(crate) answered: bool,
    /// Another Run of the Thread waits for a person.
    pub(crate) another_wait: bool,
    /// A Subagent Run of the Thread is queued, running, or waiting.
    pub(crate) active_child: bool,
    /// A finished Subagent answer of the Thread nobody delivered.
    pub(crate) undelivered: bool,
    /// The delivery Run queued or working in the Thread.
    pub(crate) delivery: Option<Id>,
    /// The automatic wake-up budget is spent, with its configured limit.
    pub(crate) budget_exhausted: Option<u32>,
    /// The Run this batch ends recorded that it still owned children.
    pub(crate) children_recorded: bool,
}

/// The batch facts Hot state does not hold yet.
#[derive(Clone, Debug, Default)]
pub(crate) struct Batch {
    /// Runs this batch makes terminal, with the status the batch records.
    pub(crate) ending: HashMap<Id, RunStatus>,
    /// Delivery Runs this batch queues, with the Thread each works.
    pub(crate) queued_deliveries: Vec<QueuedDelivery>,
    /// The Run whose wait this batch answers; it no longer waits.
    pub(crate) answered: Option<Id>,
    /// Runs this batch starts.
    pub(crate) started: Vec<Id>,
    /// Runs this batch ends that recorded Subagents still pending.
    pub(crate) pending: std::collections::HashSet<Id>,
}

/// One delivery Run a batch queues, and where it works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QueuedDelivery {
    /// The delivery Run.
    pub(crate) run: Id,
    /// The Conversation it works.
    pub(crate) chat: Id,
    /// The Thread it works.
    pub(crate) thread: Id,
}

/// The reason a Task fails when its automatic wake-up budget is spent.
#[must_use]
pub(crate) fn budget_reason(limit: u32) -> String {
    format!("the Task used all {limit} automatic Subagent wake-ups without a delivered result")
}

/// Decides the steps one bound Task takes.
///
/// The order is the contract:
///
/// 1. A binding Run still active settles nothing.
/// 2. A Thread that still waits for a person keeps the Task as it is.
/// 3. A blocked Task returns to claimed, and a delivery Run queued for it takes
///    the binding over.
/// 4. A spent wake-up budget fails the Task: the one settlement no Run event
///    records, because no delivery Run can be queued any more.
/// 5. A Thread that still has an active child or an undelivered answer waits.
/// 6. Otherwise the Task settles by how its bound Run ended.
#[must_use]
pub(crate) fn steps(snapshot: &Snapshot) -> Vec<Step> {
    if matches!(snapshot.bound, Some(RunStatus::Queued | RunStatus::Running)) {
        // The Run that owns the Task is still working.
        return Vec::new();
    }
    if snapshot.bound == Some(RunStatus::Waiting) && !snapshot.answered {
        // The bound Run stands aside on a person; so does the Task.
        return Vec::new();
    }
    if snapshot.another_wait {
        return Vec::new();
    }
    // A Task blocked on a person is already bound, so `failed` and `ready`
    // settle it directly; only a completion has to pass through `claimed`.
    let settle = |state: TaskState, reason: Option<String>| {
        let mut steps = Vec::new();
        if state == TaskState::Completed && snapshot.state == TaskState::Blocked {
            steps.push(Step::Claim);
        }
        steps.push(Step::Settle { state, reason });
        steps
    };
    if let Some(limit) = snapshot.budget_exhausted {
        // The one settlement with no Run event behind it: the automatic
        // wake-ups are spent, so no delivery Run can be queued any more.
        return settle(TaskState::Failed, Some(budget_reason(limit)));
    }
    if snapshot.bound == Some(RunStatus::Waiting) {
        // The answered Run resumes and keeps the settlement. It is not settled
        // by this batch even when no child remains.
        return (snapshot.state == TaskState::Blocked)
            .then_some(vec![Step::Claim])
            .unwrap_or_default();
    }
    if snapshot.children_recorded
        || snapshot.active_child
        || snapshot.undelivered
        || snapshot.delivery.is_some()
    {
        // A live path can still settle the Task: keep it, and let the delivery
        // Run that will settle it take the binding.
        let mut steps = Vec::new();
        if snapshot.state == TaskState::Blocked {
            steps.push(Step::Claim);
        }
        if let Some(delivery) = snapshot.delivery
            && snapshot.active_run != Some(delivery)
        {
            steps.push(Step::Bind(delivery));
        }
        return steps;
    }
    settle(
        match snapshot.bound {
            Some(RunStatus::Succeeded) => TaskState::Completed,
            Some(RunStatus::Failed) => TaskState::Failed,
            // A stopped Run, or a binding the record no longer holds, returns
            // the Task to the Board instead of keeping a dead claim.
            _ => TaskState::Ready,
        },
        None,
    )
}

/// Reads one Task's continuation snapshot.
///
/// Hot state stays authoritative for the Task, its binding, and the Thread's
/// active Runs. The projection answers what Hot no longer holds: a binding Run
/// that ended before a restart, and finished answers a delivery still owes.
pub(crate) async fn snapshot(
    store: &Store,
    state: &SharedState,
    task: &TaskView,
    batch: &Batch,
    projected: &HashMap<Id, RunStatus>,
) -> Result<Snapshot, crate::store::StoreError> {
    let (bound, another_wait, active_child, delivery) = {
        let state = state.read().map_err(|_| {
            crate::store::StoreError::Corrupt("the Space state is locked".to_owned())
        })?;
        let bound = task.active_run.and_then(|run| {
            batch
                .ending
                .get(&run)
                .copied()
                .or_else(|| state.runs.get(&run).map(|run| run.status))
                .or_else(|| projected.get(&run).copied())
        });
        let mut another_wait = false;
        let mut active_child = false;
        let mut delivery = None;
        for run in state.thread_runs(task.group, task.thread) {
            if batch.ending.contains_key(&run.id) {
                continue;
            }
            // An answered Run no longer waits, but it is still active: it
            // resumes and has to finish before the Task can settle.
            if run.status == RunStatus::Waiting && batch.answered != Some(run.id) {
                another_wait = true;
            }
            if run.subagent.is_some() && run.status.is_active() {
                active_child = true;
            }
            if run.origin == neha::record::RunOrigin::SubagentDelivery
                && run.status.is_active()
                && delivery.is_none()
            {
                delivery = Some(run.id);
            }
        }
        if let Some(queued) = batch.queued_deliveries.iter().find(|queued| {
            queued.chat == task.group
                && queued.thread == task.thread
                && !batch.ending.contains_key(&queued.run)
        }) && delivery.is_none()
        {
            delivery = Some(queued.run);
        }
        (bound, another_wait, active_child, delivery)
    };
    // Hot state keeps only active Runs; a binding that ended before this batch
    // lives in the projection. One point read answers it.
    let bound = match (bound, task.active_run) {
        (None, Some(run)) => store.reader().run_by_id(run).await?.map(|run| run.status),
        (bound, _) => bound,
    };
    let mut children_recorded = false;
    let mut undelivered = false;
    if let Some(bot) = task.claimed_by {
        let pending = store
            .reader()
            .pending_deliveries(PendingDeliveryQuery {
                bot,
                chat: Some(task.group),
                acting: None,
                cancelled: false,
            })
            .await?;
        let state = state.read().map_err(|_| {
            crate::store::StoreError::Corrupt("the Space state is locked".to_owned())
        })?;
        undelivered = pending
            .iter()
            .any(|child| !child.delivered && state.run_thread(child) == task.thread);
        if !undelivered {
            // A child ending in this batch has no projected row yet.
            undelivered = batch.ending.iter().any(|(run, status)| {
                matches!(status, RunStatus::Succeeded | RunStatus::Failed)
                    && state.runs.get(run).is_some_and(|child| {
                        child.subagent.is_some()
                            && child.chat == task.group
                            && state.run_thread(child) == task.thread
                    })
            });
        }
    }
    if let Some(bound) = task.active_run {
        children_recorded = batch.pending.contains(&bound);
    }
    Ok(Snapshot {
        state: task.state,
        active_run: task.active_run,
        bound,
        answered: task
            .active_run
            .is_some_and(|run| batch.answered == Some(run)),
        another_wait,
        active_child,
        undelivered,
        delivery,
        budget_exhausted: None,
        children_recorded,
    })
}

/// Whether a Task in this state still owns a binding Run.
#[must_use]
pub(crate) fn is_bound(state: TaskState) -> bool {
    matches!(state, TaskState::Claimed | TaskState::Blocked)
}

/// Turns continuation steps into the Task events that carry them.
///
/// The reactor and the delivery queue both use this builder, so a step means
/// the same record whether a Run event or the wake-up budget decided it.
pub(crate) fn drafts(
    task: &TaskView,
    steps: &[Step],
) -> Result<Vec<EventDraft>, crate::store::StoreError> {
    let Some(bot) = task.claimed_by else {
        return Ok(Vec::new());
    };
    let mut drafts = Vec::new();
    for step in steps {
        let (target, run, reason) = match step {
            Step::Claim => (TaskState::Claimed, task.active_run, None),
            Step::Bind(run) => (TaskState::Claimed, Some(*run), None),
            Step::Settle { state, reason } => (*state, None, reason.clone()),
        };
        let bound = is_bound(target);
        let data = serde_json::to_value(TaskStateChanged {
            task: task.task,
            state: target,
            run: bound.then_some(run).flatten(),
            bot: bound.then_some(bot),
            by: task.owner,
            reason,
        })
        .map_err(|error| crate::store::StoreError::Corrupt(error.to_string()))?;
        drafts.push(
            EventDraft::new(EventKind::TaskStateChanged, Author::Bot(bot), data).acting(task.owner),
        );
    }
    Ok(drafts)
}
