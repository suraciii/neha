//! Single authoritative Commit Policy Reactor for Board Task lifecycle.
//!
//! Instead of Bot, Vault, Dispatch, and Screen writers each querying Board
//! projections and hand-assembling `TaskStateChanged` events, they emit only
//! their own Run lifecycle events (`ApprovalRequested`, `QuestionRequested`,
//! `VaultRequested`, `RunWaiting`, `ApprovalDecided`, `QuestionDecided`,
//! `ApprovalExpired`, `QuestionExpired`, `CredentialExpired`, `VaultSaved`,
//! `VaultRequestGranted`, `VaultDeclined`, `RunResumed`, `RunFinished`,
//! `RunQueued`, `RunStarted`, `RunReply`).
//!
//! [`ProjectedStore`](neha_record_sql::store::ProjectedStore) runs [`commit_reactor`]
//! inside its write lock immediately before `CommitPlan::build_with_cold_read`,
//! enriching the batch with any derived `TaskStateChanged` drafts so the Run
//! event and its Task transition still land in the same atomic transaction,
//! projection update, and live fanout.
//!
//! Every batch is folded first: queueing, starting, asking, answering, resuming,
//! ending, and consuming are collected in record order. One question is then
//! asked once, of [`continuation`], for every Task the batch leaves without a
//! working bound Run. That keeps settlement, claiming, delivery rebinding, and
//! the blocked bookkeeping in one decision instead of one rule per writer.

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha::record::{
    Author, ControlAnswer, EventDraft, EventKind, RunOrigin, RunStatus, RunWaitReason, TaskState,
    TaskStateChanged, TaskTransitionSource,
};
use serde_json::Value;

use super::continuation::{self, Batch, QueuedRun, Step};
use neha_record::state::task_chain;
use neha_record::state::{SharedState, State, StateAccess, TaskChain, TaskView};
use neha_record_sql::store::{CommitReactor, StoreError};

/// Returns the Space's Board commit reactor for [`neha_record_sql::store::ProjectedStore`].
pub(crate) fn commit_reactor() -> CommitReactor {
    std::sync::Arc::new(|store, state, drafts| {
        Box::pin(derive_task_transitions(store, state, drafts))
    })
}

/// Derives the `TaskStateChanged` drafts the batch implies, inserted before the
/// Run events they follow from so the same atomic commit, projection update,
/// and live fanout carry both.
///
/// A Task that already has an explicit `TaskStateChanged` in `drafts` (for
/// example `task.cancel` writing `Canceled` alongside its Run ends) is left
/// untouched: the writer owns that transition and the cascade behind it.
///
/// One decision is recorded after the batch instead: a `blocked` Task that
/// stays blocked although the batch released its binding Run's own wait. The
/// reducer cannot see a child that left Hot state, and an N-1 reader still
/// projects such a release as a reclaim, so the record carries the reactor's
/// answer where every projection reads it.
pub(crate) async fn derive_task_transitions(
    store: &dyn neha_record_sql::store::RecordBackend,
    state: &SharedState,
    drafts: Vec<EventDraft>,
) -> Result<Vec<EventDraft>, StoreError> {
    let mut transitioned: HashSet<Id> = drafts
        .iter()
        .filter(|draft| draft.kind == EventKind::TaskStateChanged)
        .filter_map(|draft| parse_id(&draft.data, "task"))
        .collect();
    // A User's reply in a Task's Thread resumes an unbound Task that waits on
    // the person: a `blocked` Task lifts to `in_progress`, and a `paused` Task
    // (left by a User Stop) resumes the same way. Without this the Task would
    // stay paused after the User's Continue Message and the new Run it starts.
    let mut reply_drafts = Vec::new();
    for draft in &drafts {
        if draft.kind != EventKind::MessageAdded {
            continue;
        }
        let Author::User(user) = draft.author else {
            continue;
        };
        let Some(chat) = parse_id(&draft.data, "chat") else {
            continue;
        };
        let thread = if let Some(parent) = parse_id(&draft.data, "reply_to") {
            let Some(parent) = store.reader().message_by_id(parent).await? else {
                continue;
            };
            parent.thread_id.unwrap_or(parent.id)
        } else if let Some(run) = parse_id(&draft.data, "run") {
            let state = state
                .read()
                .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
            let Some(run) = state.runs.get(&run) else {
                continue;
            };
            run.thread_id.unwrap_or(run.message)
        } else {
            // A top-level Message opens a new Thread that has no Task yet.
            continue;
        };
        let Some(task) = store.reader().task_for_thread(chat, thread).await? else {
            continue;
        };
        if !matches!(task.state, TaskState::Blocked | TaskState::Paused)
            || task.active_run.is_some()
            || transitioned.contains(&task.task)
        {
            continue;
        }
        if !store.task_status_honesty_writable().await? {
            continue;
        }
        transitioned.insert(task.task);
        let data = serde_json::to_value(TaskStateChanged {
            task: task.task,
            state: TaskState::InProgress,
            run: None,
            bot: None,
            by: user,
            reason: None,
            source: Some(TaskTransitionSource::User),
        })
        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        reply_drafts.push(EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(user),
            data,
        ));
    }
    if !drafts.iter().any(may_affect_task) {
        let mut out = drafts;
        out.extend(reply_drafts);
        return Ok(out);
    }
    let batch = collect_batch(store, &drafts).await?;

    // What every Task this batch leaves without a working bound Run does next.
    let mut leading = Vec::new();
    let mut trailing = Vec::new();
    for task in affected_tasks(store, state, &batch).await? {
        if transitioned.contains(&task.task) || !task_chain::is_bound_task(&task) {
            continue;
        }
        let snapshot = continuation::snapshot(store, state, &task, &batch, &HashMap::new()).await?;
        let steps = continuation::steps(&snapshot);
        if steps.is_empty() {
            if continuation::stays_blocked(&snapshot)
                && snapshot
                    .chain
                    .bound()
                    .is_some_and(|binding| batch.answered.contains(&binding))
            {
                trailing.push(continuation::hold_draft(
                    &task,
                    &snapshot.chain,
                    snapshot.honest_writable,
                )?);
            }
            continue;
        }
        transitioned.insert(task.task);
        leading.extend(
            step_drafts(
                store,
                state,
                &task,
                &snapshot.chain,
                &batch,
                &steps,
                snapshot.honest_writable,
            )
            .await?,
        );
    }

    leading.extend(drafts);
    leading.extend(reply_drafts);
    leading.extend(trailing);
    Ok(leading)
}

fn may_affect_task(draft: &EventDraft) -> bool {
    matches!(
        draft.kind,
        EventKind::ApprovalRequested
            | EventKind::QuestionRequested
            | EventKind::VaultRequested
            | EventKind::RunWaiting
            | EventKind::ApprovalDecided
            | EventKind::QuestionDecided
            | EventKind::ApprovalExpired
            | EventKind::QuestionExpired
            | EventKind::CredentialExpired
            | EventKind::VaultSaved
            | EventKind::VaultRequestGranted
            | EventKind::VaultDeclined
            | EventKind::RunResumed
            | EventKind::RunFinished
            | EventKind::RunQueued
            | EventKind::RunStarted
    )
}

fn parse_id(data: &Value, field: &str) -> Option<Id> {
    let raw = data.get(field)?.as_str()?;
    raw.parse().ok()
}

fn parse_status(draft: &EventDraft) -> Option<RunStatus> {
    serde_json::from_value(draft.data.get("status")?.clone()).ok()
}

/// Folds the batch into the facts the continuation decision needs, in record
/// order.
async fn collect_batch(
    store: &dyn neha_record_sql::store::RecordBackend,
    drafts: &[EventDraft],
) -> Result<Batch, StoreError> {
    let mut batch = Batch::default();
    for draft in drafts {
        match draft.kind {
            EventKind::RunFinished => {
                if let (Some(run), Some(status)) =
                    (parse_id(&draft.data, "run"), parse_status(draft))
                {
                    batch.ending.insert(run, status);
                    let stop_cause = draft
                        .data
                        .get("stop_cause")
                        .and_then(|value| {
                            serde_json::from_value::<neha::record::RunStopCause>(value.clone()).ok()
                        });
                    batch.stop_causes.insert(run, stop_cause);
                }
            }
            EventKind::RunQueued => {
                if let Some(queued) = queued_run(draft)? {
                    batch.queued.push(queued);
                }
            }
            EventKind::RunStarted => {
                if let Some(run) = parse_id(&draft.data, "run") {
                    batch.started.insert(run);
                }
            }
            EventKind::ApprovalRequested
            | EventKind::QuestionRequested
            | EventKind::VaultRequested => {
                if let Some(run) = request_run(store, draft).await? {
                    batch.requested.insert(run);
                    batch.answered.remove(&run);
                }
            }
            EventKind::RunWaiting => {
                let Some(run) = parse_id(&draft.data, "run") else {
                    continue;
                };
                let reason = draft
                    .data
                    .get("reason")
                    .and_then(|value| serde_json::from_value::<RunWaitReason>(value.clone()).ok());
                let answer = draft
                    .data
                    .get("answer")
                    .and_then(|value| serde_json::from_value::<ControlAnswer>(value.clone()).ok());
                match (reason, answer) {
                    // A passive Take control pause is not a request.
                    (Some(RunWaitReason::Control), None) => {
                        batch.requested.remove(&run);
                    }
                    // An answered request resumes the Run; a declined takeover
                    // never waits and one accepted into control keeps waiting.
                    (Some(RunWaitReason::ControlRequest), Some(ControlAnswer::NotNow)) => {
                        batch.requested.remove(&run);
                        batch.answered.insert(run);
                    }
                    (Some(_), Some(_)) => {
                        batch.requested.insert(run);
                        batch.answered.remove(&run);
                    }
                    (Some(_), None) => {
                        batch.requested.insert(run);
                        batch.answered.remove(&run);
                    }
                    (None, _) => {}
                }
            }
            EventKind::ApprovalDecided
            | EventKind::QuestionDecided
            // An expired wait releases the Run's wait exactly like a decision:
            // nobody answered, so the claim no longer waits for that person.
            | EventKind::ApprovalExpired
            | EventKind::QuestionExpired
            | EventKind::CredentialExpired
            | EventKind::VaultSaved
            // A granted or declined credential request resumes its Run like a
            // save does; both name the Run they answer.
            | EventKind::VaultRequestGranted
            | EventKind::VaultDeclined
            | EventKind::RunResumed => {
                if let Some(run) = answered_run(store, &draft.data).await? {
                    batch.answered.insert(run);
                    batch.requested.remove(&run);
                }
            }
            EventKind::RunReply => {
                if let Some(consumed) = draft
                    .data
                    .get("consumed_deliveries")
                    .and_then(Value::as_array)
                {
                    batch.consumed.extend(
                        consumed
                            .iter()
                            .filter_map(|value| value.as_str())
                            .filter_map(|value| value.parse::<Id>().ok()),
                    );
                }
            }
            _ => {}
        }
    }
    Ok(batch)
}

/// Returns the Run one request draft belongs to.
async fn request_run(
    store: &dyn neha_record_sql::store::RecordBackend,
    draft: &EventDraft,
) -> Result<Option<Id>, StoreError> {
    if let Some(run) = parse_id(&draft.data, "run") {
        return Ok(Some(run));
    }
    // A credential request names the request, not its Run.
    let Some(request) = parse_id(&draft.data, "request") else {
        return Ok(None);
    };
    Ok(store
        .reader()
        .vault_request(request)
        .await?
        .map(|request| request.run))
}

/// Returns the Run one answered wait belongs to.
async fn answered_run(
    store: &dyn neha_record_sql::store::RecordBackend,
    data: &Value,
) -> Result<Option<Id>, StoreError> {
    if let Some(run) = parse_id(data, "run") {
        return Ok(Some(run));
    }
    // A saved credential names its request, not its Run.
    let Some(request) = parse_id(data, "request") else {
        return Ok(None);
    };
    Ok(store
        .reader()
        .vault_request(request)
        .await?
        .map(|request| request.run))
}

/// Reads Hot state for the synchronous fold.
///
/// The fold holds the lock only for its own duration; no caller awaits under it.
fn awaitless_state(state: &SharedState) -> Result<neha_record::state::StateRead<'_>, StoreError> {
    state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))
}

/// Returns the `RunQueued` fact one draft records, if it is one.
fn queued_run(draft: &EventDraft) -> Result<Option<QueuedRun>, StoreError> {
    let Some(run) = parse_id(&draft.data, "run") else {
        return Ok(None);
    };
    let (Some(chat), Some(bot)) = (parse_id(&draft.data, "chat"), parse_id(&draft.data, "bot"))
    else {
        return Ok(None);
    };
    let origin = draft
        .data
        .get("origin")
        .and_then(|value| serde_json::from_value::<RunOrigin>(value.clone()).ok())
        .unwrap_or_default();
    let subagent_parent = parse_id(&draft.data, "subagent_parent");
    let subagent = parse_id(&draft.data, "subagent");
    let thread = neha_record::state::parse_process_wake_thread(
        origin,
        draft.data.get("input").and_then(Value::as_str),
    )
    .or_else(|| parse_id(&draft.data, "message"))
    .unwrap_or(chat);
    Ok(Some(QueuedRun {
        run,
        chat,
        thread,
        bot,
        acting: draft.acting,
        origin,
        subagent,
        subagent_parent,
    }))
}

/// Returns every Task this batch can change.
///
/// A Run reaches its Task by binding it, or by working the Task's Thread as a
/// delivery Run or a Subagent. A Run outside the Thread reaches no Task at all.
async fn affected_tasks(
    store: &dyn neha_record_sql::store::RecordBackend,
    state: &SharedState,
    batch: &Batch,
) -> Result<Vec<TaskView>, StoreError> {
    let mut run_ids: Vec<Id> = batch
        .ending
        .keys()
        .chain(batch.answered.iter())
        .chain(batch.requested.iter())
        .chain(batch.started.iter())
        .copied()
        .collect();
    run_ids.sort_unstable();
    run_ids.dedup();
    let (run_ids, mut thread_pairs): (Vec<Id>, Vec<(Id, Id)>) = {
        let state = awaitless_state(state)?;
        // A Task, its bound Run, and every Subagent or delivery Run live in a
        // threaded container; a Run in a 1:1 private Chat reaches no Task, so
        // its lifecycle commit skips both SQL reads. A Run already evicted
        // from Hot keeps its binding lookup: absence from Hot is not proof
        // that its Chat is private.
        run_ids.retain(|run| {
            !state
                .runs
                .get(run)
                .is_some_and(|view| !state.is_threaded_container(view.chat))
        });
        let mut pairs: Vec<(Id, Id)> = run_ids
            .iter()
            .filter_map(|run| {
                state
                    .runs
                    .get(run)
                    .map(|view| (view.chat, state.run_thread(view)))
            })
            .collect();
        for queued in &batch.queued {
            if state.is_threaded_container(queued.chat) {
                pairs.push((queued.chat, queued.thread));
            }
        }
        (run_ids, pairs)
    };
    thread_pairs.sort_unstable();
    thread_pairs.dedup();
    if run_ids.is_empty() && thread_pairs.is_empty() {
        return Ok(Vec::new());
    }

    let reader = store.reader();
    let by_binding = reader.tasks_for_active_runs(&run_ids).await?;
    let by_thread = reader.tasks_for_threads(&thread_pairs).await?;
    let mut tasks = Vec::new();
    let mut seen = HashSet::new();
    for task in by_binding.into_iter().chain(by_thread) {
        if seen.insert(task.task) {
            tasks.push(task);
        }
    }
    Ok(tasks)
}

/// Turns the continuation steps into the Task events that carry them, the
/// dependents a completion readies, and the participant cascade a settlement
/// implies.
#[allow(clippy::too_many_arguments)]
async fn step_drafts(
    store: &dyn neha_record_sql::store::RecordBackend,
    state: &SharedState,
    task: &TaskView,
    chain: &TaskChain,
    batch: &Batch,
    steps: &[Step],
    writable: bool,
) -> Result<Vec<EventDraft>, StoreError> {
    let mut drafts = continuation::drafts(task, steps, writable)?;
    let settling = steps.iter().any(|step| matches!(step, Step::Settle { .. }));
    if settling {
        // A settled claim leaves no participant working: the binding, every
        // live child, and the Actions they never finished end in this batch.
        // Runs this batch already ends are excluded: the writer that ends them
        // owns their end, and a second one would rewrite it.
        let ending_ids: Vec<Id> = {
            let state = awaitless_state(state)?;
            chain
                .ending_runs(&state)
                .into_iter()
                .filter(|run| !batch.ending.contains_key(run))
                .collect()
        };
        let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
            &store.reader(),
            state,
            &ending_ids,
        )
        .await?;
        let state = awaitless_state(state)?;
        drafts.extend(cascade_except(
            &state,
            chain,
            &batch.ending,
            &HashSet::new(),
            &pending_approvals,
        ));
    }
    Ok(drafts)
}

/// Builds the drafts that end every live participant of a settled claim.
///
/// Each Run ends once, with its own unfinished Actions, whether the caller is
/// the reactor deriving a settlement, the budget path failing a Task, or a
/// command that writes the settlement itself. Runs are de-duplicated by
/// identifier, so a claim Run reached twice is ended once.
pub(crate) fn cascade_drafts(
    state: &State,
    chain: &TaskChain,
    pending_approvals: &HashMap<Id, neha_record::state::ApprovalView>,
) -> Vec<EventDraft> {
    cascade_except(
        state,
        chain,
        &HashMap::new(),
        &HashSet::new(),
        pending_approvals,
    )
}

/// Builds the cascade drafts while leaving `skip` Runs running.
///
/// A Bot tool can release or fail the Task it works without ending the Run
/// that made the call: that Run keeps its turn and simply loses the binding, so
/// it must not be cancelled with the claim's children.
pub(crate) fn cascade_drafts_except(
    state: &State,
    chain: &TaskChain,
    skip: &HashSet<Id>,
    pending_approvals: &HashMap<Id, neha_record::state::ApprovalView>,
) -> Vec<EventDraft> {
    cascade_except(state, chain, &HashMap::new(), skip, pending_approvals)
}

/// Builds the cascade drafts except for Runs another part of the batch ends.
fn cascade_except(
    state: &State,
    chain: &TaskChain,
    ending: &HashMap<Id, RunStatus>,
    skip: &HashSet<Id>,
    pending_approvals: &HashMap<Id, neha_record::state::ApprovalView>,
) -> Vec<EventDraft> {
    let mut ended = HashSet::new();
    let mut drafts = Vec::new();
    for run in chain.ending_runs(state) {
        if ending.contains_key(&run) || skip.contains(&run) || !ended.insert(run) {
            continue;
        }
        if let Some(run) = state.runs.get(&run) {
            drafts.extend(neha_bot::run::drafts::stop_run_drafts_with(
                state,
                run,
                pending_approvals.get(&run.id),
            ));
        }
    }
    drafts
}

/// Builds the `ready` transitions a completed Task unlocks.
pub(crate) async fn ready_dependents(
    store: &dyn neha_record_sql::store::RecordBackend,
    task: &TaskView,
    author: Author,
    transitioned: &mut HashSet<Id>,
    completed: &HashSet<Id>,
    source: Option<TaskTransitionSource>,
) -> Result<Vec<EventDraft>, StoreError> {
    let reader = store.reader();
    let candidates = reader.waiting_dependents(task.group, task.task).await?;
    let mut extra_needs: Vec<Id> = Vec::new();
    for dependent in &candidates {
        if transitioned.contains(&dependent.task) {
            continue;
        }
        for need in &dependent.needs {
            if *need != task.task && !completed.contains(need) {
                extra_needs.push(*need);
            }
        }
    }
    let need_views = reader.tasks_by_ids(&extra_needs).await?;
    let dependents = candidates
        .into_iter()
        .filter(|dependent| {
            !transitioned.contains(&dependent.task)
                && dependent.group == task.group
                && dependent.state == TaskState::Waiting
                && dependent.needs.contains(&task.task)
                && dependent.needs.iter().all(|need| {
                    *need == task.task
                        || completed.contains(need)
                        || need_views
                            .get(need)
                            .is_some_and(|need| need.state == TaskState::Completed)
                })
        })
        .map(|dependent| (dependent.task, dependent.owner))
        .collect::<Vec<_>>();
    let mut drafts = Vec::new();
    for (dependent, owner) in dependents {
        transitioned.insert(dependent);
        let data = serde_json::to_value(TaskStateChanged {
            task: dependent,
            state: TaskState::Ready,
            run: None,
            bot: None,
            by: owner,
            reason: None,
            source,
        })
        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        let draft = EventDraft::new(EventKind::TaskStateChanged, author, data);
        drafts.push(match author {
            Author::Bot(_) => draft.acting(owner),
            Author::User(_) => draft,
        });
    }
    Ok(drafts)
}
