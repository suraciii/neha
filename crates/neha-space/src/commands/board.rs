//! Board and Task commands.
//!
//! A Task belongs to a Group and one of its Threads. The Board scheduler picks
//! one idle Bot for a ready Task; the record keeps the claim and the Run
//! together so a replay never starts two Runs for one Task.

use neha::id::Id;
use neha::record::{
    Author, BoardCreated, BoardDeleted, BoardUpdated, EventDraft, EventKind, GroupBoardSet,
    TaskCreated, TaskState, TaskStateChanged, TaskUpdated,
};
use serde_json::json;

use crate::identity::Account;
use crate::server::ApiError;
use crate::state::TaskView;

use super::{
    CommandContext, CommandEnvelope, Outcome, append, json_error, read, recorded_outcome,
    replay_owned, store_error,
};

fn group_read(state: &crate::state::State, group: Id, account: Id) -> Result<(), ApiError> {
    state
        .reads_group(group, account)
        .map(|_| ())
        .ok_or_else(|| ApiError::not_found("no such Group"))
}

fn group_post(state: &crate::state::State, group: Id, account: Id) -> Result<(), ApiError> {
    group_read(state, group, account)?;
    if !state
        .group_role(group, account)
        .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
    {
        return Err(ApiError::forbidden("the User cannot post in the Group"));
    }
    Ok(())
}

fn group_assignee(
    state: &crate::state::State,
    group: Id,
    account: Id,
    assignee: Id,
) -> Result<(), ApiError> {
    state
        .bot_role(group, assignee)
        .filter(|role| role.includes(neha::record::GroupRole::Post))
        .ok_or_else(|| ApiError::invalid_argument("the assignee cannot post in the Group"))?;
    state
        .can_use_bot(assignee, account)
        .map(|_| ())
        .ok_or_else(|| ApiError::invalid_argument("the User cannot use the assignee"))
}

fn task(state: &crate::state::State, task: Id) -> Result<crate::state::TaskView, ApiError> {
    state
        .tasks
        .get(&task)
        .cloned()
        .ok_or_else(|| ApiError::not_found("no such Task"))
}

fn can_manage(state: &crate::state::State, task: &crate::state::TaskView, account: Id) -> bool {
    task.owner == account
        || state
            .group_role(task.group, account)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Manage))
}

fn task_result(task: &crate::state::TaskView) -> serde_json::Value {
    json!(task)
}

async fn tasks_for_groups(
    store: &crate::store::ProjectedStore,
    state: crate::state::StateRef<'_>,
    groups: Vec<Id>,
    account: Id,
) -> Result<Vec<TaskView>, ApiError> {
    let mut groups = groups;
    groups.sort_unstable();
    groups.dedup();
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        groups.retain(|group| state.reads_group(*group, account).is_some());
    }
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let mut tasks = store
        .reader()
        .tasks_for_groups(&groups, false)
        .await
        .map_err(store_error)?;
    tasks.sort_by_key(|task| (task.created, task.task));
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    tasks.retain(|task| {
        state.tasks.contains_key(&task.task) && state.reads_group(task.group, account).is_some()
    });
    Ok(tasks)
}

/// Lists the Tasks one Group's Board shows, after checking read access.
async fn tasks_for_group(
    store: &crate::store::ProjectedStore,
    state: crate::state::StateRef<'_>,
    group: Id,
    account: Id,
) -> Result<Vec<crate::state::TaskView>, ApiError> {
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        group_read(&state, group, account)?;
    }
    tasks_for_groups(store, state, vec![group], account).await
}

/// The Task event that follows a Run into, out of, or to the end of its work.
///
/// The projection narrows by `proj_tasks_active_run`; Hot stays the authority
/// for the Task's current binding, state, and owner. Only allowed transitions
/// produce an Event, so passive pauses and already-settled Tasks stay quiet.
pub(crate) async fn task_state_draft_for_run(
    store: &crate::store::Store,
    state: crate::state::StateRef<'_>,
    run: BoardRun,
    target: TaskState,
) -> Result<Option<EventDraft>, crate::store::StoreError> {
    let Some(task_id) = store.reader().active_task_for_run(run.run).await? else {
        return Ok(None);
    };
    let state = state
        .read()
        .map_err(|_| crate::store::StoreError::Corrupt("the Space state is locked".to_owned()))?;
    let Some(task) = state
        .tasks
        .get(&task_id)
        .filter(|task| task.active_run == Some(run.run))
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
    let bound = matches!(target, TaskState::Claimed | TaskState::Blocked);
    let data = serde_json::to_value(TaskStateChanged {
        task: task.task,
        state: target,
        run: bound.then_some(run.run),
        bot: bound.then_some(run.bot),
        by: task.owner,
        reason: None,
    })
    .map_err(|error| crate::store::StoreError::Corrupt(error.to_string()))?;
    Ok(Some(
        EventDraft::new(EventKind::TaskStateChanged, Author::Bot(run.bot), data).acting(run.acting),
    ))
}

/// The Task event that follows a Run into or out of a wait.
///
/// The projection narrows by `proj_tasks_active_run`; Hot stays the authority
/// for the Task's current binding and owner.
pub(crate) async fn task_transition_for_run(
    store: &crate::store::Store,
    state: crate::state::StateRef<'_>,
    run: &crate::state::RunView,
    target: TaskState,
) -> Result<Option<EventDraft>, ApiError> {
    task_state_draft_for_run(
        store,
        state,
        BoardRun {
            bot: run.bot,
            run: run.id,
            acting: run.acting,
        },
        target,
    )
    .await
    .map_err(store_error)
}

/// Whether a Run's finish emits its bound Task's event.
///
/// A caller that writes its own Task event — an operator stopping a Board Run
/// writes `Canceled` — passes [`TaskTransition::Omit`] and gets no Task draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskTransition {
    /// Emit the Task event that follows the Run.
    Include,
    /// The caller writes its own Task event.
    Omit,
}

/// The Task events that follow one Run's terminal status.
///
/// A completion (`Succeeded` or `Failed`) closes the Run's bound Task and, on
/// success, readies the waiting Tasks whose needs are now met. A Run that never
/// reached completion has no Task event here: its stop path writes its own.
///
/// The SQL indexes `active_task_for_run` and `completion_task_ids` find the
/// Task and its dependents, so this never walks the Hot Task map.
pub(crate) async fn task_drafts_on_run_finished(
    store: &crate::store::Store,
    state: crate::state::StateRef<'_>,
    run: BoardRun,
    status: crate::state::RunStatus,
    transition: TaskTransition,
) -> Result<Vec<EventDraft>, ApiError> {
    if transition == TaskTransition::Omit
        || !matches!(
            status,
            crate::state::RunStatus::Succeeded | crate::state::RunStatus::Failed
        )
    {
        return Ok(Vec::new());
    }
    let succeeded = status == crate::state::RunStatus::Succeeded;
    let ids = store
        .reader()
        .completion_task_ids(run.run)
        .await
        .map_err(store_error)?;
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    let Some(task) = ids
        .active
        .and_then(|task| state.tasks.get(&task))
        .filter(|task| task.active_run == Some(run.run))
    else {
        return Ok(Vec::new());
    };
    let target = if succeeded {
        neha::record::TaskState::Completed
    } else {
        neha::record::TaskState::Failed
    };
    let mut drafts = vec![
        EventDraft::new(
            EventKind::TaskStateChanged,
            Author::Bot(run.bot),
            json!({
                "task": task.task,
                "state": target,
                "run": null,
                "bot": null,
                "by": task.owner,
            }),
        )
        .acting(run.acting),
    ];
    if succeeded {
        for dependent in ids
            .dependents
            .iter()
            .filter_map(|dependent| state.tasks.get(dependent))
            .filter(|dependent| {
                dependent.group == task.group
                    && dependent.state == neha::record::TaskState::Waiting
                    && dependent.needs.contains(&task.task)
                    && dependent.needs.iter().all(|need| {
                        *need == task.task
                            || state.tasks.get(need).is_some_and(|need| {
                                need.state == neha::record::TaskState::Completed
                            })
                    })
            })
        {
            drafts.push(
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(run.bot),
                    json!({
                        "task": dependent.task,
                        "state": neha::record::TaskState::Ready,
                        "run": null,
                        "bot": null,
                        "by": dependent.owner,
                    }),
                )
                .acting(run.acting),
            );
        }
    }
    Ok(drafts)
}

/// The capabilities a bot-side Board write needs from the Run it works.
pub(crate) struct BoardWrite<'a> {
    pub(crate) store: &'a crate::store::ProjectedStore,
    pub(crate) state: crate::state::StateRef<'a>,
    pub(crate) groups: &'a crate::commands::GroupLocks,
    pub(crate) runs: &'a crate::bot::run::RunQueue,
    /// Admits the write before it reads the revision it changes.
    pub(crate) plane: &'a crate::commands::plane::CommandPlane,
}

/// The Run acting on a Board, and who answers for it.
#[derive(Clone, Copy)]
pub(crate) struct BoardRun {
    pub(crate) bot: Id,
    pub(crate) run: Id,
    pub(crate) acting: Id,
}

pub(super) async fn task_create(
    command: CommandEnvelope<'_>,
    group: Id,
    text: String,
    assignee: Option<Id>,
    tags: Vec<String>,
    needs: Vec<Id>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _group_lock = context.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (message, task, state) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        group_post(&state, group, account.id)?;
        if let Some(assignee) = assignee {
            group_assignee(&state, group, account.id, assignee)?;
        }
        for need in &needs {
            let need = state
                .tasks
                .get(need)
                .filter(|task| task.group == group)
                .ok_or_else(|| ApiError::invalid_argument("a need is a Task in the Group"))?;
            if need.state == TaskState::Canceled {
                return Err(ApiError::invalid_argument(
                    "a canceled Task cannot be a need",
                ));
            }
        }
        let task = Id::new();
        let message = Id::new();
        let state = if needs.iter().all(|need| {
            state
                .tasks
                .get(need)
                .is_some_and(|task| task.state == TaskState::Completed)
        }) {
            TaskState::Ready
        } else {
            TaskState::Waiting
        };
        (message, task, state)
    };
    let result = json!({"task": task, "message": message, "state": state});
    let mut drafts = vec![
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(account.id),
            json!({
                "message": message,
                "chat": group,
                "text": text,
                "mentions": [],
                "all_bots": false,
            }),
        ),
        EventDraft::new(
            EventKind::TaskCreated,
            Author::User(account.id),
            serde_json::to_value(TaskCreated {
                task,
                group,
                root_message: message,
                owner: account.id,
                assignee,
                tags,
                needs,
                state,
            })
            .map_err(json_error)?,
        ),
    ];
    if let Some(assignee) = assignee {
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(account.id),
            json!({
                "message": Id::new(),
                "chat": group,
                "text": "Assigned to the Bot.",
                "mentions": [assignee],
                "all_bots": false,
                "reply_to": message,
            }),
        ));
    }
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    drop(_group_lock);
    let mut outcome = Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    };
    let queued = schedule_ready(context, group).await?;
    outcome.queued = queued;
    Ok(outcome)
}

pub(super) async fn task_promote(
    command: CommandEnvelope<'_>,
    message: Id,
    assignee: Option<Id>,
    tags: Vec<String>,
    needs: Vec<Id>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let projected_message = context
        .store
        .reader()
        .message_by_id(message)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Message"))?;
    if projected_message.reply_to.is_some() {
        return Err(ApiError::invalid_argument(
            "only a root Message becomes a Task",
        ));
    }
    let group = projected_message.chat;
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.groups.contains_key(&group) {
            return Err(ApiError::invalid_argument("a Task belongs to a Group"));
        }
    }
    let _group_lock = context.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let projected_tasks = context
        .store
        .reader()
        .tasks_for_groups(&[group], false)
        .await
        .map_err(store_error)?;
    let thread_exists = context
        .store
        .reader()
        .thread(Some(group), message)
        .await
        .map_err(store_error)?
        .is_some();
    let (task_id, state, data) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        group_post(&state, group, account.id)?;
        if !thread_exists {
            return Err(ApiError::not_found("no such Message"));
        }
        let projected_tasks = projected_tasks
            .into_iter()
            .filter(|task| state.tasks.contains_key(&task.task))
            .collect::<Vec<_>>();
        if let Some(assignee) = assignee {
            group_assignee(&state, group, account.id, assignee)?;
        }
        for need in &needs {
            let need = projected_tasks
                .iter()
                .find(|task| task.task == *need)
                .filter(|task| task.group == group)
                .ok_or_else(|| ApiError::invalid_argument("a need is a Task in the Group"))?;
            if need.state == TaskState::Canceled {
                return Err(ApiError::invalid_argument(
                    "a canceled Task cannot be a need",
                ));
            }
        }
        if let Some(existing) = projected_tasks
            .iter()
            .find(|task| task.root_message == message)
        {
            return Ok(Outcome {
                committed: None,
                result: task_result(existing),
                queued: Vec::new(),
                events: Vec::new(),
            });
        }
        let task_id = Id::new();
        let state = if needs.iter().all(|need| {
            projected_tasks
                .iter()
                .find(|task| task.task == *need)
                .is_some_and(|task| task.state == TaskState::Completed)
        }) {
            TaskState::Ready
        } else {
            TaskState::Waiting
        };
        let data = TaskCreated {
            task: task_id,
            group,
            root_message: message,
            owner: account.id,
            assignee,
            tags,
            needs,
            state,
        };
        (task_id, state, data)
    };
    let result = json!({"task": task_id, "message": message, "state": state});
    let mut drafts = vec![EventDraft::new(
        EventKind::TaskCreated,
        Author::User(account.id),
        serde_json::to_value(data).map_err(json_error)?,
    )];
    if let Some(assignee) = assignee {
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(account.id),
            json!({
                "message": Id::new(),
                "chat": group,
                "text": "Assigned to the Bot.",
                "mentions": [assignee],
                "all_bots": false,
                "reply_to": message,
            }),
        ));
    }
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    let mut outcome = Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    };
    outcome.queued =
        schedule_group_locked(context.store, context.state, context.runs, group).await?;
    drop(_group_lock);
    Ok(outcome)
}

pub(super) async fn task_update(
    command: CommandEnvelope<'_>,
    task_id: Id,
    clear_assignee: bool,
    assignee: Option<Id>,
    tags: Option<Vec<String>>,
    needs: Option<Vec<Id>>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    if clear_assignee && assignee.is_some() {
        return Err(ApiError::invalid_argument(
            "a Task can name or clear its assignee, not both",
        ));
    }
    let (group, root_message) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = task(&state, task_id)?;
        if !can_manage(&state, &view, account.id) {
            return Err(ApiError::forbidden(
                "only the Task owner or a Group manager changes it",
            ));
        }
        if let Some(assignee) = assignee {
            group_assignee(&state, view.group, account.id, assignee)?;
        }
        if let Some(needs) = &needs {
            for need in needs {
                if *need == task_id {
                    return Err(ApiError::invalid_argument("a Task cannot need itself"));
                }
                state
                    .tasks
                    .get(need)
                    .filter(|task| task.group == view.group)
                    .ok_or_else(|| ApiError::invalid_argument("a need is a Task in the Group"))?;
            }
            if crate::state::forms_cycle(&state, task_id, needs) {
                return Err(ApiError::invalid_argument(
                    "a Task's dependencies cannot form a cycle",
                ));
            }
        }
        (view.group, view.root_message)
    };
    let _group_lock = context.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = task(&state, task_id)?;
        if !can_manage(&state, &view, account.id) {
            return Err(ApiError::forbidden(
                "only the Task owner or a Group manager changes it",
            ));
        }
        if !state.groups.contains_key(&view.group) {
            return Err(ApiError::not_found("no such Group"));
        }
        if let Some(assignee) = assignee {
            group_assignee(&state, view.group, account.id, assignee)?;
        }
        if let Some(needs) = &needs {
            for need in needs {
                state
                    .tasks
                    .get(need)
                    .filter(|task| task.group == view.group)
                    .ok_or_else(|| ApiError::invalid_argument("a need is a Task in the Group"))?;
            }
        }
    }
    if let Some(needs) = &needs {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if crate::state::forms_cycle(&state, task_id, needs) {
            return Err(ApiError::invalid_argument(
                "a Task's dependencies cannot form a cycle",
            ));
        }
    }
    let transition = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = task(&state, task_id)?;
        if !matches!(view.state, TaskState::Waiting | TaskState::Ready) {
            None
        } else {
            let needs = needs.as_ref().unwrap_or(&view.needs);
            let complete = needs.iter().all(|need| {
                state
                    .tasks
                    .get(need)
                    .is_some_and(|need| need.state == TaskState::Completed)
            });
            let target = if complete {
                TaskState::Ready
            } else {
                TaskState::Waiting
            };
            (target != view.state).then_some((view.owner, target))
        }
    };
    let data = TaskUpdated {
        task: task_id,
        clear_assignee: clear_assignee.then_some(true),
        assignee,
        tags,
        needs,
    };
    let result = json!({"task": task_id});
    let mut drafts = vec![EventDraft::new(
        EventKind::TaskUpdated,
        Author::User(account.id),
        serde_json::to_value(data).map_err(json_error)?,
    )];
    if let Some((owner, state)) = transition {
        drafts.push(EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(account.id),
            serde_json::to_value(TaskStateChanged {
                task: task_id,
                state,
                run: None,
                bot: None,
                by: owner,
                reason: None,
            })
            .map_err(json_error)?,
        ));
    }
    if let Some(assignee) = assignee {
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(account.id),
            json!({
                "message": Id::new(),
                "chat": group,
                "text": "Assigned to the Bot.",
                "mentions": [assignee],
                "all_bots": false,
                "reply_to": root_message,
            }),
        ));
    }
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    drop(_group_lock);
    let mut outcome = Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    };
    outcome.queued = schedule_ready(context, group).await?;
    Ok(outcome)
}

pub(super) async fn task_list(
    context: &CommandContext<'_>,
    account: &Account,
    group: Option<Id>,
    board: Option<Id>,
) -> Result<Outcome, ApiError> {
    let scoped: Result<(Vec<Id>, Option<crate::state::BoardView>), ApiError> = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(group) = group {
            group_read(&state, group, account.id)?;
            Ok((vec![group], None))
        } else if let Some(board) = board {
            let view = state
                .boards
                .get(&board)
                .ok_or_else(|| ApiError::not_found("no such Board"))?;
            let groups = state
                .groups
                .values()
                .filter(|group| group.board_id == Some(board))
                .map(|group| group.id)
                .collect();
            Ok((groups, Some(view.clone())))
        } else {
            let groups = state
                .groups
                .values()
                .filter(|group| state.reads_group(group.id, account.id).is_some())
                .map(|group| group.id)
                .collect();
            Ok((groups, None))
        }
    };
    let (groups, board) = scoped?;
    let mut tasks = tasks_for_groups(context.store, context.state, groups, account.id).await?;
    if let Some(board) = board {
        read(context.state, |state| {
            let board = state
                .boards
                .get(&board.board)
                .ok_or_else(|| ApiError::not_found("no such Board"))?;
            tasks.retain(|task| {
                state
                    .groups
                    .get(&task.group)
                    .is_some_and(|group| group.board_id == Some(board.board))
                    && (board.tags.is_empty()
                        || task.tags.iter().any(|tag| board.tags.contains(tag)))
            });
            Ok(json!(tasks))
        })
    } else {
        read(context.state, |_| Ok(json!(tasks)))
    }
}

pub(super) async fn task_show(
    context: &CommandContext<'_>,
    account: &Account,
    task_id: Id,
) -> Result<Outcome, ApiError> {
    let view = context
        .store
        .reader()
        .task_by_id(task_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Task"))?;
    read(context.state, |state| {
        if !state.tasks.contains_key(&task_id) {
            return Err(ApiError::not_found("no such Task"));
        }
        group_read(state, view.group, account.id)?;
        Ok(task_result(&view))
    })
}

async fn task_state(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    task_id: Id,
    state: TaskState,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    {
        let current = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = task(&current, task_id)?;
        if !can_manage(&current, &view, account.id) {
            return Err(ApiError::forbidden(
                "only the Task owner or a Group manager changes it",
            ));
        }
        if state == TaskState::Canceled
            && matches!(
                view.state,
                TaskState::Completed | TaskState::Failed | TaskState::Canceled
            )
        {
            return Err(ApiError::invalid_argument(
                "a finished or canceled Task cannot be canceled again",
            ));
        }
        if state == TaskState::Ready
            && !matches!(view.state, TaskState::Completed | TaskState::Failed)
        {
            return Err(ApiError::invalid_argument(
                "only a completed or failed Task can be reopened",
            ));
        }
    }
    let result = json!({"task": task_id, "state": state});
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(account.id),
            serde_json::to_value(TaskStateChanged {
                task: task_id,
                state,
                run: None,
                bot: None,
                by: account.id,
                reason: None,
            })
            .map_err(json_error)?,
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(super) async fn task_cancel(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    task_id: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let group = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = task(&state, task_id)?;
        if !can_manage(&state, &view, account.id) {
            return Err(ApiError::forbidden(
                "only the Task owner or a Group manager changes it",
            ));
        }
        view.group
    };
    let _group_lock = context.locks.groups().lock_many(&[group]).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    loop {
        let run_id = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let view = task(&state, task_id)?;
            if !can_manage(&state, &view, account.id) {
                return Err(ApiError::forbidden(
                    "only the Task owner or a Group manager changes it",
                ));
            }
            view.active_run
        };
        let Some(run_id) = run_id else {
            return task_state(
                context,
                account,
                command_id,
                fingerprint,
                task_id,
                TaskState::Canceled,
            )
            .await;
        };
        let run = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state
                .runs
                .get(&run_id)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such run"))?
        };
        let _gate = context.runs.gate(run.bot).await;
        // The Run writer holds the same gate, so this second read is the one
        // the append settles. A completion that won the race leaves nothing
        // to cancel and must not leave a canceled Task with a live Run.
        let (owner, still_bound) = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let view = task(&state, task_id)?;
            if !can_manage(&state, &view, account.id) {
                return Err(ApiError::forbidden(
                    "only the Task owner or a Group manager changes it",
                ));
            }
            let run = state
                .runs
                .get(&run_id)
                .ok_or_else(|| ApiError::not_found("no such run"))?;
            if !run.status.is_active() && run.status != crate::state::RunStatus::Cancelled {
                return Err(ApiError::invalid_argument(
                    "the Task's Run already finished; reopen or inspect the Task",
                ));
            }
            (view.owner, view.active_run == Some(run_id))
        };
        if !still_bound {
            continue;
        }
        let result = json!({"task": task_id, "state": TaskState::Canceled});
        let (mut drafts, confirmation) = if run.status == crate::state::RunStatus::Cancelled {
            (Vec::new(), None)
        } else {
            let (drafts, confirmation) =
                crate::bot::commands::runs::stop_end_events_without_task(context, &run)?;
            (drafts, Some(confirmation))
        };
        drafts.insert(
            0,
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::User(account.id),
                serde_json::to_value(TaskStateChanged {
                    task: task_id,
                    state: TaskState::Canceled,
                    run: None,
                    bot: None,
                    by: owner,
                    reason: None,
                })
                .map_err(json_error)?,
            ),
        );
        let appended = append(
            context.store,
            command_id,
            fingerprint,
            drafts,
            Some(result.clone()),
            confirmation
                .map(|confirmation| {
                    crate::commands::maybe_settle_legacy_command(
                        run.settles_command,
                        run.command,
                        confirmation,
                    )
                })
                .unwrap_or(None),
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.store, command_id).await;
        }
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![run.bot],
            events: appended.events,
        });
    }
}

pub(super) async fn task_reopen(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    task_id: Id,
) -> Result<Outcome, ApiError> {
    let group = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = task(&state, task_id)?;
        if view.owner != account.id {
            return Err(ApiError::forbidden("only the Task owner reopens it"));
        }
        view.group
    };
    let mut outcome = task_state(
        context,
        account,
        command_id,
        fingerprint,
        task_id,
        TaskState::Ready,
    )
    .await?;
    outcome.queued = schedule_ready(context, group).await?;
    Ok(outcome)
}

pub(super) async fn board_create(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    name: String,
    claimants: Vec<Id>,
    tags: Vec<String>,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    if name.trim().is_empty() {
        return Err(ApiError::invalid_argument("a Board needs a name"));
    }
    let board = Id::new();
    let result = json!({"board": board});
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::BoardCreated,
            Author::User(account.id),
            serde_json::to_value(BoardCreated {
                board,
                owner: account.id,
                name,
                claimants,
                tags,
            })
            .map_err(json_error)?,
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(super) async fn board_update(
    command: CommandEnvelope<'_>,
    board: Id,
    name: Option<String>,
    claimants: Option<Vec<Id>>,
    tags: Option<Vec<String>>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .boards
            .get(&board)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        if view.owner != account.id {
            return Err(ApiError::forbidden("only the Board owner changes it"));
        }
    }
    let result = json!({"board": board});
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::BoardUpdated,
            Author::User(account.id),
            serde_json::to_value(BoardUpdated {
                board,
                name,
                claimants,
                tags,
            })
            .map_err(json_error)?,
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(super) async fn board_delete(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    board: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // Serialize with every attach/detach, including a Group created while
    // this deletion waits. The audience and the detach events must describe
    // the attachments at the commit.
    let _attachments = context.locks.board_attachments().await;
    let group_ids = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.groups.keys().copied().collect::<Vec<_>>()
    };
    let _group_locks = context.locks.groups().lock_many(&group_ids).await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (owner, groups) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .boards
            .get(&board)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        if view.owner != account.id {
            return Err(ApiError::forbidden("only the Board owner deletes it"));
        }
        let groups = state
            .groups
            .values()
            .filter(|group| group.board_id == Some(board))
            .map(|group| group.id)
            .collect::<Vec<_>>();
        (view.owner, groups)
    };
    let result = json!({"board": board});
    let mut drafts = Vec::new();
    for group in &groups {
        drafts.push(EventDraft::new(
            EventKind::GroupBoardSet,
            Author::User(account.id),
            serde_json::to_value(GroupBoardSet {
                group: *group,
                board: None,
            })
            .map_err(json_error)?,
        ));
    }
    drafts.push(EventDraft::new(
        EventKind::BoardDeleted,
        Author::User(account.id),
        serde_json::to_value(BoardDeleted {
            board,
            owner: Some(owner),
            groups,
        })
        .map_err(json_error)?,
    ));
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// A Board is readable by its owner, an admin, or a reader of a Group it is
/// attached to: the Group's Board view names it and its Tasks.
fn reads_board(
    state: &crate::state::State,
    board: &crate::state::BoardView,
    account: &Account,
) -> bool {
    board.owner == account.id
        || account.is_admin
        || state.groups.values().any(|group| {
            group.board_id == Some(board.board) && state.reads_group(group.id, account.id).is_some()
        })
}

pub(super) fn board_list(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        let mut boards = state
            .boards
            .values()
            .filter(|board| reads_board(state, board, account))
            .cloned()
            .collect::<Vec<_>>();
        boards.sort_by_key(|board| (board.created, board.board));
        Ok(json!(boards))
    })
}

pub(super) fn board_show(
    context: &CommandContext<'_>,
    account: &Account,
    board: Id,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        let board = state
            .boards
            .get(&board)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        if !reads_board(state, &board, account) {
            return Err(ApiError::not_found("no such Board"));
        }
        Ok(json!(board))
    })
}

pub(super) async fn group_board_set(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    group: Id,
    board: Option<Id>,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _attachments = context.locks.board_attachments().await;
    let _group_lock = context.locks.groups().lock_many(&[group]).await;
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state
            .group_role(group, account.id)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Manage))
        {
            return Err(ApiError::forbidden("only a Group manager attaches a Board"));
        }
        if let Some(board) = board {
            state
                .boards
                .get(&board)
                .ok_or_else(|| ApiError::not_found("no such Board"))?;
        }
    }
    let result = json!({"group": group, "board": board});
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::GroupBoardSet,
            Author::User(account.id),
            serde_json::to_value(GroupBoardSet { group, board }).map_err(json_error)?,
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    drop(_group_lock);
    let mut outcome = Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    };
    outcome.queued = schedule_ready(context, group).await?;
    Ok(outcome)
}

/// Claims ready Tasks for idle Bots and records each claim with its Run.
async fn schedule_ready(context: &CommandContext<'_>, group: Id) -> Result<Vec<Id>, ApiError> {
    schedule_group(
        context.store,
        context.state,
        context.locks.groups(),
        context.runs,
        group,
    )
    .await
}

/// Claims ready Tasks for one Group; the Run pump calls it after a Run ends.
pub(crate) async fn schedule_group(
    store: &crate::store::ProjectedStore,
    state: crate::state::StateRef<'_>,
    groups: &crate::commands::GroupLocks,
    runs: &crate::bot::run::RunQueue,
    group: Id,
) -> Result<Vec<Id>, ApiError> {
    let _group_lock = groups.lock_many(&[group]).await;
    schedule_group_locked(store, state, runs, group).await
}

/// Claims ready Tasks while the caller already holds the Group lock.
async fn schedule_group_locked(
    store: &crate::store::ProjectedStore,
    state: crate::state::StateRef<'_>,
    runs: &crate::bot::run::RunQueue,
    group: Id,
) -> Result<Vec<Id>, ApiError> {
    let mut queued = Vec::new();
    let ready_tasks = store
        .reader()
        .tasks_for_groups(&[group], true)
        .await
        .map_err(store_error)?;
    let mut candidates = ready_tasks.into_iter().map(Some).collect::<Vec<_>>();
    loop {
        let (index, task_id, bots) = {
            let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
            let group_view = state
                .groups
                .get(&group)
                .ok_or_else(|| ApiError::not_found("no such Group"))?;
            let board = group_view
                .board_id
                .and_then(|board| state.boards.get(&board));
            let mut candidate = None;
            for (index, task) in candidates.iter().enumerate() {
                let Some(task) = task else {
                    continue;
                };
                if !state
                    .group_role(group, task.owner)
                    .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                {
                    continue;
                }
                let mut bots = if let Some(assignee) = task.assignee {
                    vec![assignee]
                } else if let Some(board) = board {
                    if board.tags.is_empty() || task.tags.iter().any(|tag| board.tags.contains(tag))
                    {
                        board.claimants.clone()
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                bots.sort_unstable();
                bots.dedup();
                bots.retain(|bot| {
                    state
                        .bot_role(group, *bot)
                        .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                });
                if !bots.is_empty() {
                    candidate = Some((index, task.task, bots));
                    break;
                }
            }
            match candidate {
                Some(candidate) => candidate,
                None => break,
            }
        };
        // The projection counts a Bot's active Runs without scanning Hot.
        // The Run pump records every new Run under the same admit lock, so the
        // count this pass confirms after taking the lock is the one the claim
        // joins.
        let mut idle = None;
        for bot in bots {
            let active = store
                .reader()
                .active_run_count(bot)
                .await
                .map_err(store_error)?;
            if active == 0 {
                idle = Some(bot);
                break;
            }
        }
        let Some(bot) = idle else {
            // Every eligible Bot works another Run; try the next ready Task
            // and let a later pass claim this one.
            candidates[index] = None;
            continue;
        };
        let task = candidates[index]
            .take()
            .ok_or_else(|| ApiError::internal("the Board candidate disappeared"))?;
        let _admit = runs.admit(bot).await;
        let active = store
            .reader()
            .active_run_count(bot)
            .await
            .map_err(store_error)?;
        {
            let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
            if !state
                .tasks
                .get(&task_id)
                .is_some_and(|task| task.state == TaskState::Ready && task.active_run.is_none())
                || !state
                    .bot_role(group, bot)
                    .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                || active != 0
            {
                continue;
            }
        }
        let run = Id::new();
        let command = Id::new();
        let position = active
            .checked_add(1)
            .and_then(|position| u32::try_from(position).ok())
            .ok_or_else(|| ApiError::internal("too many runs are active"))?;
        let result = json!({
            "task": task_id,
            "run": run,
            "bot": bot,
            "position": position,
        });
        let appended = append(
            store,
            command,
            format!("board.claim:{command}"),
            vec![
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    serde_json::to_value(TaskStateChanged {
                        task: task_id,
                        state: TaskState::Claimed,
                        run: Some(run),
                        bot: Some(bot),
                        by: task.owner,
                        reason: None,
                    })
                    .map_err(json_error)?,
                )
                .acting(task.owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "message": task.root_message,
                        "command": command,
                        "settles_command": false,
                        "allow_silent": false,
                        "origin": "board_task",
                    }),
                )
                .acting(task.owner),
            ],
            Some(result),
            None,
        )
        .await?;
        if !appended.existing {
            queued.push(bot);
        }
    }
    Ok(queued)
}

/// Creates a Task from inside a Bot Run.
pub(crate) async fn create_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    text: String,
    tags: Vec<String>,
    needs: Vec<Id>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    let BoardWrite {
        store,
        state,
        groups,
        runs,
        plane,
    } = write;
    let BoardRun { bot, run, acting } = run;
    let gate = runs.gate(bot).await;
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let live = state
            .runs
            .get(&run)
            .is_some_and(|run| run.status.is_active());
        if !live {
            return Err(ApiError::conflict("the Run already ended"));
        }
    }
    // The dispatched action already checked the acting Member; this adds the
    // Space-wide write freeze before the Task and its Message are recorded.
    let context = plane.context(Id::new());
    super::admit_write_gate(&context, acting, true, false).await?;
    let (message, task, initial) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        if !state.groups.contains_key(&group) {
            return Err(ApiError::not_found("no such Group"));
        }
        if !state
            .group_role(group, acting)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        {
            return Err(ApiError::forbidden("the User cannot post in the Group"));
        }
        for need in &needs {
            state
                .tasks
                .get(need)
                .filter(|task| task.group == group)
                .ok_or_else(|| ApiError::invalid_argument("a need is a Task in the Group"))?;
        }
        let initial = if needs.iter().all(|need| {
            state
                .tasks
                .get(need)
                .is_some_and(|task| task.state == TaskState::Completed)
        }) {
            TaskState::Ready
        } else {
            TaskState::Waiting
        };
        (Id::new(), Id::new(), initial)
    };
    let result = json!({"task": task, "message": message});
    let command = Id::new();
    append(
        store,
        command,
        format!("board.tool.create:{command}"),
        vec![
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": message,
                    "chat": group,
                    "text": text,
                    "mentions": [],
                    "all_bots": false,
                }),
            )
            .acting(acting),
            EventDraft::new(
                EventKind::TaskCreated,
                Author::Bot(bot),
                serde_json::to_value(TaskCreated {
                    task,
                    group,
                    root_message: message,
                    owner: acting,
                    assignee: None,
                    tags,
                    needs,
                    state: initial,
                })
                .map_err(json_error)?,
            )
            .acting(acting),
        ],
        Some(result.clone()),
        None,
    )
    .await?;
    drop(gate);
    let queued = schedule_group(store, state, groups, runs, group).await?;
    Ok((result, queued))
}

/// Returns the Tasks a Group Bot may read.
pub(crate) async fn list_from_bot(
    store: &crate::store::ProjectedStore,
    state: crate::state::StateRef<'_>,
    group: Id,
    acting: Id,
) -> Result<serde_json::Value, ApiError> {
    Ok(json!(tasks_for_group(store, state, group, acting).await?))
}

/// Settles the Task one Bot Run owns.
pub(crate) async fn settle_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    task_id: Id,
    target: TaskState,
    reason: Option<String>,
) -> Result<serde_json::Value, ApiError> {
    let BoardWrite {
        store,
        state,
        runs,
        plane,
        ..
    } = write;
    let BoardRun { bot, run, acting } = run;
    let _gate = runs.gate(bot).await;
    let owner = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let live = state
            .runs
            .get(&run)
            .is_some_and(|run| run.status.is_active());
        if !live {
            return Err(ApiError::conflict("the Run already ended"));
        }
        let task = task(&state, task_id)?;
        if task.active_run != Some(run) || task.claimed_by != Some(bot) {
            return Err(ApiError::forbidden("this Run does not own the Task"));
        }
        if task.owner != acting {
            return Err(ApiError::forbidden("the Task belongs to another User"));
        }
        task.owner
    };
    // The dispatched action already checked the acting Member; this adds the
    // Space-wide write freeze before the Task's state is recorded.
    let context = plane.context(Id::new());
    super::admit_write_gate(&context, acting, true, false).await?;
    let result = json!({"task": task_id, "state": target});
    let command = Id::new();
    append(
        store,
        command,
        format!("board.tool.settle:{command}"),
        vec![
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                serde_json::to_value(TaskStateChanged {
                    task: task_id,
                    state: target,
                    run: None,
                    bot: None,
                    by: owner,
                    reason,
                })
                .map_err(json_error)?,
            )
            .acting(acting),
        ],
        Some(result.clone()),
        None,
    )
    .await?;
    Ok(result)
}
