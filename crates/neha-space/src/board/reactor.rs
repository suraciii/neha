//! Single authoritative Commit Policy Reactor for Board Task lifecycle.
//!
//! Instead of Bot, Vault, Dispatch, and Screen writers each querying Board
//! projections and hand-assembling `TaskStateChanged` events, they emit only
//! their own Run lifecycle events (`ApprovalRequested`, `QuestionRequested`,
//! `VaultRequested`, `RunWaiting`, `ApprovalDecided`, `QuestionDecided`,
//! `VaultSaved`, `RunResumed`, `RunFinished`, `RunQueued`, `RunStarted`).
//!
//! [`ProjectedStore`](crate::store::ProjectedStore) runs [`commit_reactor`]
//! inside its write lock immediately before `CommitPlan::build_with_preload`,
//! enriching the batch with any derived `TaskStateChanged` drafts so the Run
//! event and its Task transition still land in the same atomic transaction,
//! projection update, and live fanout.
//!
//! A request blocks its Task before the request is recorded. Everything else
//! is one question — what does the Task do next? — asked once, of
//! [`continuation`], for every Task this batch leaves without a working bound
//! Run. That keeps settlement, claiming, delivery rebinding, and the blocked
//! bookkeeping in one decision instead of one rule per writer.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, RunOrigin, RunStatus, RunWaitReason, TaskState, TaskStateChanged,
};
use serde_json::Value;

use super::continuation::{self, Batch, QueuedDelivery, Step};
use crate::state::{SharedState, TaskView};
use crate::store::{CommitReactor, Store, StoreError};

/// Returns the Space's Board commit reactor for [`crate::store::ProjectedStore`].
pub(crate) fn commit_reactor() -> CommitReactor {
    Arc::new(|store, state, drafts| Box::pin(derive_task_transitions(store, state, drafts)))
}

/// Derives the `TaskStateChanged` drafts the batch implies, inserted before the
/// Run events they follow from so the same atomic commit, projection update,
/// and live fanout carry both.
///
/// A Task that already has an explicit `TaskStateChanged` in `drafts` (for
/// example `task.cancel` writing `Canceled` alongside its Run ends) is left
/// untouched: the writer owns that transition.
pub(crate) async fn derive_task_transitions(
    store: &Store,
    state: &SharedState,
    drafts: Vec<EventDraft>,
) -> Result<Vec<EventDraft>, StoreError> {
    if !drafts.iter().any(may_affect_task) {
        return Ok(drafts);
    }
    let batch = collect_batch(state, &drafts)?;
    let mut transitioned_tasks: HashSet<Id> = drafts
        .iter()
        .filter(|draft| draft.kind == EventKind::TaskStateChanged)
        .filter_map(|draft| parse_id(&draft.data, "task"))
        .collect();

    // A request blocks its Task before the request record lands.
    let mut enriched = Vec::with_capacity(drafts.len() + 4);
    for draft in drafts {
        if request_blocks_task(&draft)
            && let Some(task_draft) = block_draft(state, &draft, &mut transitioned_tasks)?
        {
            enriched.push(task_draft);
        }
        enriched.push(draft);
    }

    // What every Task this batch leaves without a working bound Run does next.
    let mut leading = Vec::new();
    for task in affected_tasks(state, &batch)? {
        if transitioned_tasks.contains(&task.task) {
            continue;
        }
        let snapshot = continuation::snapshot(store, state, &task, &batch, &HashMap::new()).await?;
        let steps = continuation::steps(&snapshot);
        if steps.is_empty() {
            continue;
        }
        transitioned_tasks.insert(task.task);
        leading.extend(step_drafts(state, &task, &steps, &mut transitioned_tasks)?);
    }

    leading.extend(enriched);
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
            | EventKind::VaultSaved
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

/// Reads the facts the continuation decision needs but Hot state does not hold.
fn collect_batch(state: &SharedState, drafts: &[EventDraft]) -> Result<Batch, StoreError> {
    let mut batch = Batch::default();
    for draft in drafts {
        match draft.kind {
            EventKind::RunFinished => {
                if let (Some(run), Some(status)) =
                    (parse_id(&draft.data, "run"), parse_status(draft))
                {
                    batch.ending.insert(run, status);
                    if draft
                        .data
                        .get("subagents_pending")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        batch.pending.insert(run);
                    }
                }
            }
            EventKind::RunQueued => {
                if let Some(queued) = queued_delivery(state, &draft.data)? {
                    batch.queued_deliveries.push(queued);
                }
            }
            EventKind::RunStarted => {
                if let Some(run) = parse_id(&draft.data, "run") {
                    batch.started.push(run);
                }
            }
            EventKind::ApprovalDecided
            | EventKind::QuestionDecided
            | EventKind::VaultSaved
            | EventKind::RunResumed => {
                if let Some(run) = answered_run(state, draft, &draft.data)? {
                    batch.answered = Some(run);
                }
            }
            _ => {}
        }
    }
    Ok(batch)
}

/// Returns the Run one answered wait belongs to.
fn answered_run(
    state: &SharedState,
    _draft: &EventDraft,
    data: &Value,
) -> Result<Option<Id>, StoreError> {
    if let Some(run) = parse_id(data, "run") {
        return Ok(Some(run));
    }
    // A saved credential names its request, not its Run.
    let Some(request) = parse_id(data, "request") else {
        return Ok(None);
    };
    let state = state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
    Ok(state
        .vault_requests
        .get(&request)
        .map(|request| request.run))
}

/// Returns the delivery Run one `neha.run.queued` draft queues, if it is one.
fn queued_delivery(
    state: &SharedState,
    data: &Value,
) -> Result<Option<QueuedDelivery>, StoreError> {
    let Some(origin) = data.get("origin").cloned() else {
        return Ok(None);
    };
    if serde_json::from_value::<RunOrigin>(origin).ok() != Some(RunOrigin::SubagentDelivery) {
        return Ok(None);
    }
    let (Some(run), Some(chat), Some(message)) = (
        parse_id(data, "run"),
        parse_id(data, "chat"),
        parse_id(data, "message"),
    ) else {
        return Ok(None);
    };
    let state = state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
    let thread = state
        .message(message, chat)
        .and_then(|message| message.thread_id)
        .unwrap_or(message);
    Ok(Some(QueuedDelivery { run, chat, thread }))
}

/// Returns every Task this batch can change.
fn affected_tasks(state: &SharedState, batch: &Batch) -> Result<Vec<TaskView>, StoreError> {
    let state = state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
    let mut tasks = Vec::new();
    let mut seen = HashSet::new();
    for run_id in batch
        .ending
        .keys()
        .chain(batch.answered.iter())
        .chain(batch.started.iter())
    {
        if let Some(task) = state
            .tasks
            .values()
            .find(|task| task.active_run == Some(*run_id))
            && seen.insert(task.task)
        {
            tasks.push(task.clone());
            continue;
        }
        // A child Run, a delivery Run waiting for its binding, or a start after
        // the binding ended all reach their Task through the Thread.
        if let Some(run) = state.runs.get(run_id)
            && (run.subagent.is_some() || run.origin == RunOrigin::SubagentDelivery)
            && let Some(task) = state.task_for_thread(run.chat, state.run_thread(run))
            && seen.insert(task.task)
        {
            tasks.push(task.clone());
        }
    }
    for queued in &batch.queued_deliveries {
        if let Some(task) = state.task_for_thread(queued.chat, queued.thread)
            && seen.insert(task.task)
        {
            tasks.push(task.clone());
        }
    }
    Ok(tasks)
}

/// Whether one draft is a request that blocks the Task it belongs to.
fn request_blocks_task(draft: &EventDraft) -> bool {
    match draft.kind {
        EventKind::ApprovalRequested | EventKind::QuestionRequested | EventKind::VaultRequested => {
            true
        }
        EventKind::RunWaiting => {
            // Only an unanswered Control request (Takeover) blocks a Board
            // Task. Passive Take control (`Control`) and answered takeover
            // records (`TakeControl` / `NotNow`) keep the Task as is.
            draft
                .data
                .get("reason")
                .and_then(|value| serde_json::from_value::<RunWaitReason>(value.clone()).ok())
                == Some(RunWaitReason::Takeover)
                && draft.data.get("answer").is_none_or(Value::is_null)
        }
        _ => false,
    }
}

/// Builds the `blocked` transition one request implies.
fn block_draft(
    state: &SharedState,
    draft: &EventDraft,
    transitioned_tasks: &mut HashSet<Id>,
) -> Result<Option<EventDraft>, StoreError> {
    let Some(run_id) = parse_id(&draft.data, "run") else {
        return Ok(None);
    };
    let state = state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
    let Some(run) = state.runs.get(&run_id) else {
        return Ok(None);
    };
    // A main Run blocks the Task it is bound to; a Subagent blocks the Task
    // whose Thread it works, without ever becoming its binding.
    let task = match state
        .tasks
        .values()
        .find(|task| task.active_run == Some(run_id))
    {
        Some(task) => Some(task),
        None => state
            .task_for_thread(run.chat, state.run_thread(run))
            .filter(|task| task.claimed_by == Some(run.bot)),
    };
    let Some(task) = task else {
        return Ok(None);
    };
    if task.state != TaskState::Claimed || transitioned_tasks.contains(&task.task) {
        return Ok(None);
    }
    let Some(bot) = task.claimed_by else {
        return Ok(None);
    };
    transitioned_tasks.insert(task.task);
    let data = serde_json::to_value(TaskStateChanged {
        task: task.task,
        state: TaskState::Blocked,
        run: task.active_run,
        bot: Some(bot),
        by: task.owner,
        reason: None,
    })
    .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    Ok(Some(
        EventDraft::new(EventKind::TaskStateChanged, Author::Bot(bot), data).acting(run.acting),
    ))
}

/// Turns the continuation steps into the Task events that carry them, plus the
/// dependents a completion readies.
fn step_drafts(
    state: &SharedState,
    task: &TaskView,
    steps: &[Step],
    transitioned_tasks: &mut HashSet<Id>,
) -> Result<Vec<EventDraft>, StoreError> {
    let mut drafts = continuation::drafts(task, steps)?;
    if steps.iter().any(|step| {
        matches!(
            step,
            Step::Settle {
                state: TaskState::Completed,
                ..
            }
        )
    }) && let Some(bot) = task.claimed_by
    {
        drafts.extend(ready_dependents(state, task, bot, transitioned_tasks)?);
    }
    Ok(drafts)
}

/// Builds the `ready` transitions a completed Task unlocks.
fn ready_dependents(
    state: &SharedState,
    task: &TaskView,
    bot: Id,
    transitioned_tasks: &mut HashSet<Id>,
) -> Result<Vec<EventDraft>, StoreError> {
    let state = state
        .read()
        .map_err(|_| StoreError::Corrupt("the Space state is locked".to_owned()))?;
    let dependents = state
        .tasks
        .values()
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
        .collect::<Vec<_>>();
    let mut drafts = Vec::new();
    for (dependent, owner) in dependents {
        transitioned_tasks.insert(dependent);
        let data = serde_json::to_value(TaskStateChanged {
            task: dependent,
            state: TaskState::Ready,
            run: None,
            bot: None,
            by: owner,
            reason: None,
        })
        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        drafts.push(
            EventDraft::new(EventKind::TaskStateChanged, Author::Bot(bot), data).acting(owner),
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
                EventKind::TaskStateChanged,
                EventKind::RunWaiting,
                EventKind::RunResumed,
            ],
            "the continuation claims the Task before the answered wait lands"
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
        let queued = derive(
            &fx,
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(fx.bot),
                    json!({
                        "run": delivery,
                        "chat": fx.group,
                        "bot": fx.bot,
                        "command": delivery,
                        "message": fx.root,
                        "settles_command": false,
                        "allow_silent": true,
                        "origin": "subagent_delivery",
                    }),
                )
                .acting(fx.owner),
            ],
        )
        .await;
        let binding = queued
            .iter()
            .find(|draft| draft.kind == EventKind::TaskStateChanged)
            .expect("queueing the delivery Rebinds the Task")
            .clone();
        assert_eq!(binding.data["state"], json!("claimed"));
        assert_eq!(binding.data["run"], json!(delivery));
        assert_eq!(binding.data["bot"], json!(fx.bot));
        let queue_draft = queued
            .into_iter()
            .find(|draft| draft.kind == EventKind::RunQueued)
            .expect("the delivery Run is queued");
        fx.store
            .append(AppendRequest::new(
                Id::new(),
                "delivery-start",
                vec![binding.clone(), queue_draft],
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
