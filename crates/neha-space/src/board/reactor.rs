//! Single authoritative Commit Policy Reactor for Board Task lifecycle.
//!
//! Instead of Bot, Vault, Dispatch, and Screen writers each querying Board
//! projections and hand-assembling `TaskStateChanged` events, they emit only
//! their own Run lifecycle events (`ApprovalRequested`, `QuestionRequested`,
//! `VaultRequested`, `RunWaiting`, `ApprovalDecided`, `QuestionDecided`,
//! `VaultSaved`, `RunResumed`, `RunFinished`).
//!
//! [`ProjectedStore`](crate::store::ProjectedStore) runs [`commit_reactor`]
//! inside its write lock immediately before `CommitPlan::build_with_preload`,
//! enriching the batch with any derived `TaskStateChanged` drafts so the Run
//! event and its Task transition still land in the same atomic transaction,
//! projection update, and live fanout.

use std::collections::HashSet;
use std::sync::Arc;

use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, RunOrigin, RunStatus, RunWaitReason, TaskState, TaskStateChanged,
};
use serde_json::Value;

use crate::state::{RunView, SharedState, State, TaskView};
use crate::store::{CommitReactor, Store, StoreError};

/// Returns the Space's Board commit reactor for [`crate::store::ProjectedStore`].
pub(crate) fn commit_reactor() -> CommitReactor {
    Arc::new(|store, state, drafts| Box::pin(derive_task_transitions(store, state, drafts)))
}

/// Derives any `TaskStateChanged` drafts implied by Run lifecycle events in
/// `drafts`, inserting each derived draft immediately before the triggering
/// event in the same atomic commit batch.
///
/// The projection indexes (`active_task_for_run` and `completion_task_ids`)
/// narrow Task lookup without scanning Hot `State::tasks`; Hot `State` stays
/// authoritative for each Task's current binding, state, and owner.
///
/// Any Task that already has an explicit `TaskStateChanged` in `drafts` (for
/// example `task.cancel` writing `Canceled` alongside `RunFinished(Cancelled)`)
/// is left untouched.
pub(crate) async fn derive_task_transitions(
    store: &Store,
    state: &SharedState,
    drafts: Vec<EventDraft>,
) -> Result<Vec<EventDraft>, StoreError> {
    if !drafts.iter().any(may_affect_task) {
        return Ok(drafts);
    }

    let mut transitioned_tasks: HashSet<Id> = drafts
        .iter()
        .filter(|draft| draft.kind == EventKind::TaskStateChanged)
        .filter_map(|draft| parse_id(&draft.data, "task"))
        .collect();
    let finished_runs: HashSet<Id> = drafts
        .iter()
        .filter(|draft| draft.kind == EventKind::RunFinished)
        .filter_map(|draft| parse_id(&draft.data, "run"))
        .collect();

    let mut enriched = Vec::with_capacity(drafts.len());
    for draft in drafts {
        match draft.kind {
            EventKind::ApprovalRequested
            | EventKind::QuestionRequested
            | EventKind::VaultRequested => {
                if let Some(run_id) = parse_id(&draft.data, "run")
                    && !finished_runs.contains(&run_id)
                    && let Some(task_draft) = block_task_draft(
                        store,
                        state,
                        run_id,
                        draft.acting,
                        &mut transitioned_tasks,
                    )
                    .await?
                {
                    enriched.push(task_draft);
                }
            }
            EventKind::RunWaiting => {
                // Only an unanswered Control request (Takeover) blocks a Board
                // Task. Passive Take control (`Control`) and answered takeover
                // records (`TakeControl` / `NotNow`) keep the Task as is.
                let is_takeover_wait =
                    draft.data.get("reason").and_then(|value| {
                        serde_json::from_value::<RunWaitReason>(value.clone()).ok()
                    }) == Some(RunWaitReason::Takeover)
                        && draft.data.get("answer").is_none_or(Value::is_null);
                if is_takeover_wait
                    && let Some(run_id) = parse_id(&draft.data, "run")
                    && !finished_runs.contains(&run_id)
                    && let Some(task_draft) = block_task_draft(
                        store,
                        state,
                        run_id,
                        draft.acting,
                        &mut transitioned_tasks,
                    )
                    .await?
                {
                    enriched.push(task_draft);
                }
            }
            EventKind::ApprovalDecided => {
                if let Some(run_id) = parse_id(&draft.data, "run")
                    && !finished_runs.contains(&run_id)
                {
                    let quiet = state
                        .read()
                        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?
                        .runs
                        .get(&run_id)
                        .is_some_and(|run| run.quiet);
                    if !quiet
                        && let Some(task_draft) = resume_task_draft(
                            store,
                            state,
                            run_id,
                            None,
                            draft.acting,
                            &mut transitioned_tasks,
                        )
                        .await?
                    {
                        enriched.push(task_draft);
                    }
                }
            }
            EventKind::QuestionDecided | EventKind::RunResumed => {
                if let Some(run_id) = parse_id(&draft.data, "run")
                    && !finished_runs.contains(&run_id)
                    && let Some(task_draft) = resume_task_draft(
                        store,
                        state,
                        run_id,
                        None,
                        draft.acting,
                        &mut transitioned_tasks,
                    )
                    .await?
                {
                    enriched.push(task_draft);
                }
            }
            EventKind::VaultSaved => {
                // Only `vault_submit` carries a non-null `request` id; regular
                // `vault_set` writes have `"request": null`.
                if let Some(request_id) = parse_id(&draft.data, "request") {
                    let resolved = {
                        let guard = state.read().map_err(|_| {
                            StoreError::Corrupt("the Space state is locked".to_owned())
                        })?;
                        guard
                            .vault_requests
                            .get(&request_id)
                            .map(|request| (request.run, request.bot, request.acting))
                    };
                    if let Some((run_id, bot, acting)) = resolved
                        && !finished_runs.contains(&run_id)
                        && let Some(task_draft) = resume_task_draft(
                            store,
                            state,
                            run_id,
                            Some((bot, acting)),
                            draft.acting,
                            &mut transitioned_tasks,
                        )
                        .await?
                    {
                        enriched.push(task_draft);
                    }
                }
            }
            EventKind::RunFinished => {
                if let Some(run_id) = parse_id(&draft.data, "run")
                    && let Some(status) = draft
                        .data
                        .get("status")
                        .and_then(|value| serde_json::from_value::<RunStatus>(value.clone()).ok())
                {
                    match status {
                        RunStatus::Succeeded => {
                            // A Run that still owns active or undelivered
                            // Subagents leaves its Task claimed and bound: the
                            // deliveries settle it once the last child result
                            // has reached the parent.
                            let subagents_pending = draft
                                .data
                                .get("subagents_pending")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            if !subagents_pending {
                                let derived = completion_task_drafts(
                                    store,
                                    state,
                                    run_id,
                                    draft.acting,
                                    &mut transitioned_tasks,
                                )
                                .await?;
                                enriched.extend(derived);
                            }
                        }
                        RunStatus::Failed => {
                            if let Some(task_draft) = single_task_draft(
                                store,
                                state,
                                run_id,
                                None,
                                draft.acting,
                                TaskState::Failed,
                                &mut transitioned_tasks,
                            )
                            .await?
                            {
                                enriched.push(task_draft);
                            }
                        }
                        RunStatus::Cancelled => {
                            if let Some(task_draft) = single_task_draft(
                                store,
                                state,
                                run_id,
                                None,
                                draft.acting,
                                TaskState::Ready,
                                &mut transitioned_tasks,
                            )
                            .await?
                            {
                                enriched.push(task_draft);
                            }
                        }
                        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting => {}
                    }
                }
            }
            EventKind::RunStarted => {
                // A delivery Run queued while its parent was still waiting
                // starts after the parent ended; it takes the Task binding
                // over then, in the same transaction that records its start,
                // so its own end can settle the Task.
                if let Some(run_id) = parse_id(&draft.data, "run")
                    && let Some(task_draft) =
                        delivery_rebind_draft(state, run_id, &mut transitioned_tasks)?
                {
                    enriched.push(task_draft);
                }
            }
            _ => {}
        }
        enriched.push(draft);
    }

    Ok(enriched)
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
            | EventKind::VaultSaved
            | EventKind::RunResumed
            | EventKind::RunFinished
            | EventKind::RunStarted
    )
}

fn parse_id(data: &Value, field: &str) -> Option<Id> {
    let raw = data.get(field)?.as_str()?;
    raw.parse().ok()
}

fn resolve_actor(
    state: &crate::state::State,
    run_id: Id,
    fallback_actor: Option<(Id, Id)>,
    task: &crate::state::TaskView,
    draft_acting: Option<Id>,
) -> Option<(Id, Id)> {
    if let Some(run) = state.runs.get(&run_id) {
        return Some((run.bot, run.acting));
    }
    if let Some((bot, acting)) = fallback_actor {
        return Some((bot, acting));
    }
    task.claimed_by
        .map(|bot| (bot, draft_acting.unwrap_or(task.owner)))
}

async fn single_task_draft(
    store: &Store,
    state: &SharedState,
    run_id: Id,
    fallback_actor: Option<(Id, Id)>,
    draft_acting: Option<Id>,
    target: TaskState,
    transitioned_tasks: &mut HashSet<Id>,
) -> Result<Option<EventDraft>, StoreError> {
    let Some(task_id) = store.reader().active_task_for_run(run_id).await? else {
        return Ok(None);
    };
    if transitioned_tasks.contains(&task_id) {
        return Ok(None);
    }
    let state = state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
    let Some(task) = state
        .tasks
        .get(&task_id)
        .filter(|task| task.active_run == Some(run_id))
    else {
        return Ok(None);
    };
    let transitions = matches!(
        (task.state, target),
        (TaskState::Claimed, TaskState::Blocked)
            | (TaskState::Blocked, TaskState::Claimed)
            | (
                TaskState::Claimed | TaskState::Blocked,
                TaskState::Failed | TaskState::Ready
            )
    );
    if !transitions {
        return Ok(None);
    }
    // Resolving one request returns the Task to claimed only when the Thread
    // has no other request pending: a parent Run and its Subagents share one
    // Task, so any one of them still waiting keeps the Task blocked.
    if target == TaskState::Claimed && thread_waits(&state, task, run_id) {
        return Ok(None);
    }
    let Some((bot, acting)) = resolve_actor(&state, run_id, fallback_actor, task, draft_acting)
    else {
        return Ok(None);
    };
    let bound = matches!(target, TaskState::Claimed | TaskState::Blocked);
    let data = serde_json::to_value(TaskStateChanged {
        task: task.task,
        state: target,
        run: bound.then_some(run_id),
        bot: bound.then_some(bot),
        by: task.owner,
        reason: None,
    })
    .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    transitioned_tasks.insert(task.task);
    Ok(Some(
        EventDraft::new(EventKind::TaskStateChanged, Author::Bot(bot), data).acting(acting),
    ))
}

/// Blocks the Task a child Run's request belongs to.
///
/// A Subagent is not a Task's `active_run`, so the projection index cannot find
/// its Task: the Thread it works names the Task instead.
async fn block_task_draft(
    store: &Store,
    state: &SharedState,
    run_id: Id,
    draft_acting: Option<Id>,
    transitioned_tasks: &mut HashSet<Id>,
) -> Result<Option<EventDraft>, StoreError> {
    if let Some(draft) = single_task_draft(
        store,
        state,
        run_id,
        None,
        draft_acting,
        TaskState::Blocked,
        transitioned_tasks,
    )
    .await?
    {
        return Ok(Some(draft));
    }
    child_task_draft(
        state,
        run_id,
        draft_acting,
        TaskState::Blocked,
        transitioned_tasks,
    )
}

/// Returns the Task a resolved request releases to claimed.
///
/// The parent Run is found through the Task binding; a child Subagent through
/// the Thread it works.
async fn resume_task_draft(
    store: &Store,
    state: &SharedState,
    run_id: Id,
    fallback_actor: Option<(Id, Id)>,
    draft_acting: Option<Id>,
    transitioned_tasks: &mut HashSet<Id>,
) -> Result<Option<EventDraft>, StoreError> {
    if let Some(draft) = single_task_draft(
        store,
        state,
        run_id,
        fallback_actor,
        draft_acting,
        TaskState::Claimed,
        transitioned_tasks,
    )
    .await?
    {
        return Ok(Some(draft));
    }
    child_task_draft(
        state,
        run_id,
        draft_acting,
        TaskState::Claimed,
        transitioned_tasks,
    )
}

/// Builds the Task transition a child Run's lifecycle implies.
///
/// The Task keeps its binding: a child blocks and releases the parent's claim,
/// it never becomes the Task's `active_run`. Its request also cannot move a
/// Task whose Thread still waits on another Run.
fn child_task_draft(
    state: &SharedState,
    run_id: Id,
    draft_acting: Option<Id>,
    target: TaskState,
    transitioned_tasks: &mut HashSet<Id>,
) -> Result<Option<EventDraft>, StoreError> {
    let state = state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
    let Some(run) = state.runs.get(&run_id) else {
        return Ok(None);
    };
    if run.subagent.is_none() {
        return Ok(None);
    }
    let Some(task) = child_task(&state, run) else {
        return Ok(None);
    };
    let transitions = matches!(
        (task.state, target),
        (TaskState::Claimed, TaskState::Blocked) | (TaskState::Blocked, TaskState::Claimed)
    );
    if !transitions || transitioned_tasks.contains(&task.task) {
        return Ok(None);
    }
    if target == TaskState::Claimed && thread_waits(&state, task, run_id) {
        return Ok(None);
    }
    let (task_id, active_run, claimed_by, owner) =
        (task.task, task.active_run, task.claimed_by, task.owner);
    let Some(bot) = claimed_by else {
        return Ok(None);
    };
    let acting = draft_acting.unwrap_or(owner);
    transitioned_tasks.insert(task_id);
    let data = serde_json::to_value(TaskStateChanged {
        task: task_id,
        state: target,
        run: active_run,
        bot: Some(bot),
        by: owner,
        reason: None,
    })
    .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    Ok(Some(
        EventDraft::new(EventKind::TaskStateChanged, Author::Bot(bot), data).acting(acting),
    ))
}

/// Returns the Task a child Run works, when the child's Bot is its claimant.
fn child_task<'a>(state: &'a State, run: &RunView) -> Option<&'a TaskView> {
    let task = state.task_for_thread(run.chat, state.run_thread(run))?;
    (task.claimed_by == Some(run.bot)).then_some(task)
}

/// Whether a Task Thread still waits for an answer other than `except`.
fn thread_waits(state: &State, task: &TaskView, except: Id) -> bool {
    state.runs.values().any(|run| {
        run.id != except
            && run.status == RunStatus::Waiting
            && run.chat == task.group
            && state.run_thread(run) == task.thread
    })
}

/// Rebinds a Task to the Subagent delivery Run that takes its settlement over.
///
/// The delivery Run is queued once its parent ends, but it can wait in the
/// queue behind a parent that was only waiting when the child finished. When it
/// starts after that parent is terminal, the Task would otherwise keep a bound
/// Run that can never settle it, so the start moves the binding.
fn delivery_rebind_draft(
    state: &SharedState,
    run_id: Id,
    transitioned_tasks: &mut HashSet<Id>,
) -> Result<Option<EventDraft>, StoreError> {
    let (task_id, bot, owner, acting) = {
        let state = state
            .read()
            .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
        let Some(run) = state.runs.get(&run_id) else {
            return Ok(None);
        };
        if run.origin != RunOrigin::SubagentDelivery {
            return Ok(None);
        }
        let Some(task) = child_task(&state, run) else {
            return Ok(None);
        };
        let bound_terminal = task.active_run.is_none_or(|bound| {
            state
                .runs
                .get(&bound)
                .is_none_or(|bound| bound.status.is_terminal())
        });
        if task.state != TaskState::Claimed
            || task.active_run == Some(run_id)
            || !bound_terminal
            || transitioned_tasks.contains(&task.task)
        {
            return Ok(None);
        }
        let acting = state.runs.get(&run_id).map_or(task.owner, |run| run.acting);
        (task.task, run.bot, task.owner, acting)
    };
    task_binding_draft(task_id, run_id, bot, owner, acting, transitioned_tasks)
}

/// Writes the `claimed` binding of one Task to one delivery Run.
fn task_binding_draft(
    task: Id,
    run: Id,
    bot: Id,
    owner: Id,
    acting: Id,
    transitioned_tasks: &mut HashSet<Id>,
) -> Result<Option<EventDraft>, StoreError> {
    transitioned_tasks.insert(task);
    let data = serde_json::to_value(TaskStateChanged {
        task,
        state: TaskState::Claimed,
        run: Some(run),
        bot: Some(bot),
        by: owner,
        reason: None,
    })
    .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    Ok(Some(
        EventDraft::new(EventKind::TaskStateChanged, Author::Bot(bot), data).acting(acting),
    ))
}

async fn completion_task_drafts(
    store: &Store,
    state: &SharedState,
    run_id: Id,
    draft_acting: Option<Id>,
    transitioned_tasks: &mut HashSet<Id>,
) -> Result<Vec<EventDraft>, StoreError> {
    let ids = store.reader().completion_task_ids(run_id).await?;
    let state = state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
    let Some(task) = ids
        .active
        .and_then(|task_id| state.tasks.get(&task_id))
        .filter(|task| task.active_run == Some(run_id))
    else {
        return Ok(Vec::new());
    };
    if transitioned_tasks.contains(&task.task) || task.state != TaskState::Claimed {
        return Ok(Vec::new());
    }
    let Some((bot, acting)) = resolve_actor(&state, run_id, None, task, draft_acting) else {
        return Ok(Vec::new());
    };
    transitioned_tasks.insert(task.task);

    let data = serde_json::to_value(TaskStateChanged {
        task: task.task,
        state: TaskState::Completed,
        run: None,
        bot: None,
        by: task.owner,
        reason: None,
    })
    .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    let mut drafts =
        vec![EventDraft::new(EventKind::TaskStateChanged, Author::Bot(bot), data).acting(acting)];

    let ready_dependents: Vec<(Id, Id)> = ids
        .dependents
        .iter()
        .filter_map(|dependent_id| state.tasks.get(dependent_id))
        .filter(|dependent| {
            !transitioned_tasks.contains(&dependent.task)
                && dependent.group == task.group
                && dependent.state == TaskState::Waiting
                && dependent.needs.contains(&task.task)
                && dependent.needs.iter().all(|need| {
                    *need == task.task
                        || state
                            .tasks
                            .get(need)
                            .is_some_and(|need| need.state == TaskState::Completed)
                })
        })
        .map(|dependent| (dependent.task, dependent.owner))
        .collect();

    for (dependent_id, dependent_owner) in ready_dependents {
        transitioned_tasks.insert(dependent_id);
        let data = serde_json::to_value(TaskStateChanged {
            task: dependent_id,
            state: TaskState::Ready,
            run: None,
            bot: None,
            by: dependent_owner,
            reason: None,
        })
        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        drafts.push(
            EventDraft::new(EventKind::TaskStateChanged, Author::Bot(bot), data).acting(acting),
        );
    }

    Ok(drafts)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use neha::id::Id;
    use neha::record::{
        Author, EventDraft, EventKind, GroupGrantSet, GroupMemberAdded, GroupMemberRef,
        GroupPrincipal, GroupRole, RunResumeReason, RunStatus, RunWaitReason, TakeoverAnswer,
        TaskCreated, TaskState, TaskStateChanged,
    };
    use serde_json::json;

    use super::*;
    use crate::home::Home;
    use crate::store::{AppendRequest, ProjectedStore, Store};

    struct Fixture {
        _dir: tempfile::TempDir,
        store: Arc<ProjectedStore>,
        owner: Id,
        bot: Id,
        group: Id,
        root: Id,
        task: Id,
        dependent: Id,
        run: Id,
    }

    impl Fixture {
        /// Queues and starts one Subagent Run of the fixture's parent Run.
        async fn queue_child(&self, child: Id, subagent: Id) {
            let command = Id::new();
            self.store
                .append(AppendRequest::new(
                    Id::new(),
                    "queue-child",
                    vec![
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(self.bot),
                            json!({
                                "run": child,
                                "chat": self.group,
                                "bot": self.bot,
                                "command": command,
                                "message": self.root,
                                "settles_command": false,
                                "allow_silent": true,
                                "origin": "subagent",
                                "subagent": subagent,
                                "subagent_title": "Child",
                                "subagent_parent": self.run,
                                "input": "do it",
                            }),
                        )
                        .acting(self.owner),
                        EventDraft::new(
                            EventKind::RunStarted,
                            Author::Bot(self.bot),
                            json!({
                                "run": child,
                                "chat": self.group,
                                "bot": self.bot,
                                "command": command,
                                "message": self.root,
                            }),
                        )
                        .acting(self.owner),
                    ],
                ))
                .await
                .unwrap();
        }
    }

    async fn setup_claimed_task() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let record = Arc::new(Store::open(&home).await.unwrap());
        let store = ProjectedStore::open(record).await.unwrap();
        store.set_commit_reactor(commit_reactor());

        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let root_a = Id::new();
        let root_b = Id::new();
        let task = Id::new();
        let dependent = Id::new();
        let run = Id::new();
        let command = Id::new();

        let drafts = vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Owner", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Worker",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({
                    "group": group,
                    "owner": owner,
                    "name": "Team",
                }),
            ),
            EventDraft::new(
                EventKind::GroupMemberAdded,
                Author::User(owner),
                serde_json::to_value(GroupMemberAdded {
                    group,
                    member: GroupMemberRef::Bot { id: bot },
                    added_by: owner,
                })
                .unwrap(),
            ),
            EventDraft::new(
                EventKind::GroupGrantSet,
                Author::User(owner),
                serde_json::to_value(GroupGrantSet {
                    group,
                    principal: GroupPrincipal::Bot { id: bot },
                    role: GroupRole::Post,
                })
                .unwrap(),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": root_a, "chat": group, "text": "Task A"}),
            ),
            EventDraft::new(
                EventKind::TaskCreated,
                Author::User(owner),
                serde_json::to_value(TaskCreated {
                    task,
                    group,
                    root_message: root_a,
                    owner,
                    assignee: Some(bot),
                    tags: Vec::new(),
                    needs: Vec::new(),
                    state: TaskState::Ready,
                })
                .unwrap(),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": root_b, "chat": group, "text": "Task B"}),
            ),
            EventDraft::new(
                EventKind::TaskCreated,
                Author::User(owner),
                serde_json::to_value(TaskCreated {
                    task: dependent,
                    group,
                    root_message: root_b,
                    owner,
                    assignee: Some(bot),
                    tags: Vec::new(),
                    needs: vec![task],
                    state: TaskState::Waiting,
                })
                .unwrap(),
            ),
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                serde_json::to_value(TaskStateChanged {
                    task,
                    state: TaskState::Claimed,
                    run: Some(run),
                    bot: Some(bot),
                    by: owner,
                    reason: None,
                })
                .unwrap(),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "message": root_a,
                    "command": command,
                    "settles_command": false,
                    "allow_silent": false,
                    "origin": "board_task",
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "command": command,
                    "message": root_a,
                }),
            )
            .acting(owner),
        ];

        store
            .append(AppendRequest::new(Id::new(), "setup", drafts))
            .await
            .unwrap();

        Fixture {
            _dir: dir,
            store,
            owner,
            bot,
            group,
            root: root_a,
            task,
            dependent,
            run,
        }
    }

    #[tokio::test]
    async fn takeover_wait_blocks_and_resume_reclaims_while_passive_control_stays_claimed() {
        let fx = setup_claimed_task().await;

        // Passive Take control must NOT block the Task.
        let passive = fx
            .store
            .append(AppendRequest::new(
                Id::new(),
                "passive-wait",
                vec![
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(fx.bot),
                        json!({"run": fx.run, "reason": RunWaitReason::Control, "text": null}),
                    )
                    .acting(fx.owner),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(passive.events.len(), 1);
        assert_eq!(
            fx.store.shared_state().read().unwrap().tasks[&fx.task].state,
            TaskState::Claimed
        );

        // Resuming from passive Control stays Claimed with no extra Task event.
        let passive_resume = fx
            .store
            .append(AppendRequest::new(
                Id::new(),
                "passive-resume",
                vec![
                    EventDraft::new(
                        EventKind::RunResumed,
                        Author::Bot(fx.bot),
                        json!({
                            "run": fx.run,
                            "reason": RunResumeReason::Control,
                            "instruction": "resumed",
                        }),
                    )
                    .acting(fx.owner),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(passive_resume.events.len(), 1);

        // An unanswered Takeover request blocks the Task atomically.
        let request = Id::new();
        let blocked = fx
            .store
            .append(AppendRequest::new(
                Id::new(),
                "takeover-wait",
                vec![
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(fx.bot),
                        json!({
                            "run": fx.run,
                            "reason": RunWaitReason::Takeover,
                            "text": "Need login",
                            "request": request,
                        }),
                    )
                    .acting(fx.owner),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(blocked.events.len(), 2);
        assert_eq!(blocked.events[0].kind, EventKind::TaskStateChanged);
        assert_eq!(blocked.events[1].kind, EventKind::RunWaiting);
        assert_eq!(
            fx.store.shared_state().read().unwrap().tasks[&fx.task].state,
            TaskState::Blocked
        );

        // Declining Takeover emits answered RunWaiting + RunResumed; reactor
        // reclaims the Task once right before RunResumed.
        let resumed = fx
            .store
            .append(AppendRequest::new(
                Id::new(),
                "takeover-decline",
                vec![
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::User(fx.owner),
                        json!({
                            "run": fx.run,
                            "reason": RunWaitReason::Takeover,
                            "text": "Need login",
                            "answer": TakeoverAnswer::NotNow,
                            "request": request,
                        }),
                    )
                    .acting(fx.owner),
                    EventDraft::new(
                        EventKind::RunResumed,
                        Author::Bot(fx.bot),
                        json!({
                            "run": fx.run,
                            "reason": RunResumeReason::TakeoverDeclined,
                            "instruction": "continue",
                        }),
                    )
                    .acting(fx.owner),
                ],
            ))
            .await
            .unwrap();
        let kinds: Vec<EventKind> = resumed.events.iter().map(|event| event.kind).collect();
        assert_eq!(
            kinds,
            vec![
                EventKind::RunWaiting,
                EventKind::TaskStateChanged,
                EventKind::RunResumed,
            ]
        );
        assert_eq!(
            fx.store.shared_state().read().unwrap().tasks[&fx.task].state,
            TaskState::Claimed
        );
    }

    #[tokio::test]
    async fn run_succeeded_completes_task_and_readies_waiting_dependent() {
        let fx = setup_claimed_task().await;

        let appended = fx
            .store
            .append(AppendRequest::new(
                Id::new(),
                "finish-ok",
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(fx.bot),
                        json!({
                            "run": fx.run,
                            "status": RunStatus::Succeeded,
                            "reply": null,
                            "usage": neha::usage::Usage::default(),
                            "error": null,
                        }),
                    )
                    .acting(fx.owner),
                ],
            ))
            .await
            .unwrap();

        let kinds: Vec<EventKind> = appended.events.iter().map(|event| event.kind).collect();
        assert_eq!(
            kinds,
            vec![
                EventKind::TaskStateChanged,
                EventKind::TaskStateChanged,
                EventKind::RunFinished,
            ]
        );
        let shared = fx.store.shared_state();
        let state = shared.read().unwrap();
        assert_eq!(state.tasks[&fx.task].state, TaskState::Completed);
        assert_eq!(state.tasks[&fx.task].active_run, None);
        assert_eq!(state.tasks[&fx.dependent].state, TaskState::Ready);
    }

    #[tokio::test]
    async fn run_cancelled_readies_task_unless_caller_cancels_task_explicitly() {
        // Case 1: Run stop without explicit TaskStateChanged -> Task returns to Ready.
        let fx1 = setup_claimed_task().await;
        fx1.store
            .append(AppendRequest::new(
                Id::new(),
                "stop-run",
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(fx1.bot),
                        json!({
                            "run": fx1.run,
                            "status": RunStatus::Cancelled,
                            "reply": null,
                            "usage": neha::usage::Usage::default(),
                            "error": null,
                        }),
                    )
                    .acting(fx1.owner),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(
            fx1.store.shared_state().read().unwrap().tasks[&fx1.task].state,
            TaskState::Ready
        );

        // Case 2: Explicit TaskStateChanged(Canceled) alongside RunFinished(Cancelled)
        // must not be overridden by a derived Ready event.
        let fx2 = setup_claimed_task().await;
        let appended = fx2
            .store
            .append(AppendRequest::new(
                Id::new(),
                "cancel-task",
                vec![
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::User(fx2.owner),
                        serde_json::to_value(TaskStateChanged {
                            task: fx2.task,
                            state: TaskState::Canceled,
                            run: None,
                            bot: None,
                            by: fx2.owner,
                            reason: None,
                        })
                        .unwrap(),
                    ),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(fx2.bot),
                        json!({
                            "run": fx2.run,
                            "status": RunStatus::Cancelled,
                            "reply": null,
                            "usage": neha::usage::Usage::default(),
                            "error": null,
                        }),
                    )
                    .acting(fx2.owner),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(appended.events.len(), 2);
        assert_eq!(
            fx2.store.shared_state().read().unwrap().tasks[&fx2.task].state,
            TaskState::Canceled
        );
    }

    /// Runs the reactor over `drafts` without committing them.
    async fn derive(fx: &Fixture, drafts: Vec<EventDraft>) -> Vec<EventDraft> {
        derive_task_transitions(fx.store.as_ref(), &fx.store.shared_state(), drafts)
            .await
            .unwrap()
    }

    fn task(fx: &Fixture) -> crate::state::TaskView {
        fx.store.shared_state().read().unwrap().tasks[&fx.task].clone()
    }

    /// Queues and starts one delivery Run of the fixture's Bot.
    async fn queue_delivery(fx: &Fixture, run: Id) {
        fx.store
            .append(AppendRequest::new(
                Id::new(),
                "queue-delivery",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(fx.bot),
                        json!({
                            "run": run,
                            "chat": fx.group,
                            "bot": fx.bot,
                            "command": run,
                            "message": fx.root,
                            "settles_command": false,
                            "allow_silent": true,
                            "origin": "subagent_delivery",
                        }),
                    )
                    .acting(fx.owner),
                ],
            ))
            .await
            .unwrap();
    }

    /// Ends the fixture's parent Run with Subagents still pending.
    async fn finish_parent_with_pending_subagents(fx: &Fixture) -> Vec<neha::record::Event> {
        fx.store
            .append(AppendRequest::new(
                Id::new(),
                "finish-pending",
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(fx.bot),
                        json!({
                            "run": fx.run,
                            "status": RunStatus::Succeeded,
                            "reply": null,
                            "usage": neha::usage::Usage::default(),
                            "error": null,
                            "subagents_pending": true,
                        }),
                    )
                    .acting(fx.owner),
                ],
            ))
            .await
            .unwrap()
            .events
    }

    #[tokio::test]
    async fn a_parent_that_still_owns_subagents_leaves_the_task_claimed() {
        let fx = setup_claimed_task().await;
        let events = finish_parent_with_pending_subagents(&fx).await;

        assert_eq!(events.len(), 1, "the reactor settles nothing");
        assert_eq!(events[0].kind, EventKind::RunFinished);
        let task = task(&fx);
        assert_eq!(task.state, TaskState::Claimed);
        assert_eq!(task.active_run, Some(fx.run));
        assert_eq!(
            fx.store.shared_state().read().unwrap().tasks[&fx.dependent].state,
            TaskState::Waiting,
            "a dependent of an unsettled Task cannot start"
        );

        // The end record carries the answer, so a cold replay reaches the same
        // claimed Task without a delivery queue to ask.
        let mut replayed = crate::state::State::default();
        fx.store.replay(&mut replayed).await.unwrap();
        assert_eq!(replayed.tasks[&fx.task].state, TaskState::Claimed);
        assert_eq!(replayed.tasks[&fx.task].active_run, Some(fx.run));
    }

    #[tokio::test]
    async fn a_delivery_run_takes_the_binding_and_settles_the_task() {
        let fx = setup_claimed_task().await;
        finish_parent_with_pending_subagents(&fx).await;
        let delivery = Id::new();
        queue_delivery(&fx, delivery).await;

        // The delivery was queued while its parent was still waiting: its
        // start moves the binding, in the same transaction as the start.
        let derived = derive(
            &fx,
            vec![
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(fx.bot),
                    json!({
                        "run": delivery,
                        "chat": fx.group,
                        "bot": fx.bot,
                        "command": delivery,
                        "message": fx.root,
                    }),
                )
                .acting(fx.owner),
            ],
        )
        .await;
        let binding = derived
            .iter()
            .find(|draft| draft.kind == EventKind::TaskStateChanged)
            .expect("the delivery Run start rebinds the Task")
            .clone();
        assert_eq!(binding.data["state"], json!("claimed"));
        assert_eq!(binding.data["run"], json!(delivery));
        assert_eq!(binding.data["bot"], json!(fx.bot));

        let started = derived
            .into_iter()
            .find(|draft| draft.kind == EventKind::RunStarted)
            .expect("the Run start is still recorded");
        fx.store
            .append(AppendRequest::new(
                Id::new(),
                "delivery-start",
                vec![binding.clone(), started],
            ))
            .await
            .unwrap();
        assert_eq!(task(&fx).active_run, Some(delivery));

        // The delivery delivered the last child, so its end settles the Task.
        let events = fx
            .store
            .append(AppendRequest::new(
                Id::new(),
                "delivery-finish",
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(fx.bot),
                        json!({
                            "run": delivery,
                            "status": RunStatus::Succeeded,
                            "reply": null,
                            "usage": neha::usage::Usage::default(),
                            "error": null,
                            "subagents_pending": false,
                        }),
                    )
                    .acting(fx.owner),
                ],
            ))
            .await
            .unwrap();
        let task_events: Vec<&str> = events
            .events
            .iter()
            .filter(|event| event.kind == EventKind::TaskStateChanged)
            .filter_map(|event| event.data["state"].as_str())
            .collect();
        assert_eq!(task_events, vec!["completed", "ready"]);
        {
            let state = fx.store.shared_state();
            let state = state.read().unwrap();
            assert_eq!(state.tasks[&fx.task].state, TaskState::Completed);
            assert_eq!(state.tasks[&fx.task].active_run, None);
            assert_eq!(state.tasks[&fx.dependent].state, TaskState::Ready);
        }

        let mut replayed = crate::state::State::default();
        fx.store.replay(&mut replayed).await.unwrap();
        assert_eq!(replayed.tasks[&fx.task].state, TaskState::Completed);
        assert_eq!(replayed.tasks[&fx.dependent].state, TaskState::Ready);
    }

    #[tokio::test]
    async fn a_child_approval_blocks_the_task_without_taking_its_binding() {
        let fx = setup_claimed_task().await;
        let child = Id::new();
        fx.queue_child(child, Id::new()).await;

        let derived = derive(
            &fx,
            vec![
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(fx.bot),
                    json!({"run": child}),
                )
                .acting(fx.owner),
            ],
        )
        .await;
        let blocked = derived
            .iter()
            .find(|draft| draft.kind == EventKind::TaskStateChanged)
            .expect("a child Approval blocks its Board Task");
        assert_eq!(blocked.data["state"], json!("blocked"));
        assert_eq!(
            blocked.data["run"],
            json!(fx.run),
            "the child is never the Task's binding"
        );
        assert_eq!(blocked.data["bot"], json!(fx.bot));
        assert_eq!(blocked.data["task"], json!(fx.task));
    }

    #[tokio::test]
    async fn a_child_resume_reclaims_only_after_every_thread_request_is_answered() {
        let fx = setup_claimed_task().await;
        let child_a = Id::new();
        let child_b = Id::new();
        fx.queue_child(child_a, Id::new()).await;
        fx.queue_child(child_b, Id::new()).await;

        // The Task is blocked, and child A and the parent Run both wait.
        fx.store
            .append(AppendRequest::new(
                Id::new(),
                "block-and-wait",
                vec![
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::Bot(fx.bot),
                        serde_json::to_value(TaskStateChanged {
                            task: fx.task,
                            state: TaskState::Blocked,
                            run: Some(fx.run),
                            bot: Some(fx.bot),
                            by: fx.owner,
                            reason: None,
                        })
                        .unwrap(),
                    )
                    .acting(fx.owner),
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(fx.bot),
                        json!({"run": child_a, "reason": RunWaitReason::Control, "text": null}),
                    )
                    .acting(fx.owner),
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(fx.bot),
                        json!({"run": fx.run, "reason": RunWaitReason::Control, "text": null}),
                    )
                    .acting(fx.owner),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(task(&fx).state, TaskState::Blocked);

        // Answering the child leaves the parent's request pending.
        let decided = derive(
            &fx,
            vec![
                EventDraft::new(
                    EventKind::ApprovalDecided,
                    Author::User(fx.owner),
                    json!({"run": child_a, "approval": Id::new(), "allow": true}),
                )
                .acting(fx.owner),
            ],
        )
        .await;
        assert!(
            !decided
                .iter()
                .any(|draft| draft.kind == EventKind::TaskStateChanged),
            "the Task stays blocked while the parent Run still waits"
        );

        // The child resumes, and answering the parent releases the Task.
        fx.store
            .append(AppendRequest::new(
                Id::new(),
                "child-resume",
                vec![
                    EventDraft::new(
                        EventKind::RunResumed,
                        Author::Bot(fx.bot),
                        json!({
                            "run": child_a,
                            "reason": RunResumeReason::Control,
                            "instruction": "resumed",
                        }),
                    )
                    .acting(fx.owner),
                ],
            ))
            .await
            .unwrap();
        let decided = derive(
            &fx,
            vec![
                EventDraft::new(
                    EventKind::ApprovalDecided,
                    Author::User(fx.owner),
                    json!({"run": fx.run, "approval": Id::new(), "allow": true}),
                )
                .acting(fx.owner),
            ],
        )
        .await;
        let claimed = decided
            .iter()
            .find(|draft| draft.kind == EventKind::TaskStateChanged)
            .expect("the last answered request reclaims the Task");
        assert_eq!(claimed.data["state"], json!("claimed"));
        assert_eq!(claimed.data["run"], json!(fx.run));
    }
}
