//! The Task and Board projection.

use neha::id::Id;
use neha::record::{
    BoardCreated, BoardDeleted, BoardUpdated, Event, GroupBoardSet, TaskCreated, TaskState,
    TaskStateChanged, TaskUpdated,
};

use super::{BoardView, State, TaskView};

/// Whether every dependency of one Task is complete.
fn ready(state: &State, task: &TaskView) -> bool {
    task.needs.iter().all(|need| {
        state
            .tasks
            .get(need)
            .is_some_and(|task| task.state == TaskState::Completed)
    })
}

fn depends_on(
    state: &State,
    from: Id,
    target: Id,
    seen: &mut std::collections::HashSet<Id>,
) -> bool {
    if !seen.insert(from) {
        return false;
    }
    let Some(task) = state.tasks.get(&from) else {
        return false;
    };
    task.needs
        .iter()
        .any(|need| *need == target || depends_on(state, *need, target, seen))
}

/// Whether replacing one Task's needs would make a cycle.
pub(crate) fn forms_cycle(state: &State, task: Id, needs: &[Id]) -> bool {
    needs
        .iter()
        .any(|need| depends_on(state, *need, task, &mut std::collections::HashSet::new()))
}

/// Recomputes the waiting/ready state of downstream Tasks.
fn unlock(state: &mut State) {
    loop {
        let unlocked = state
            .tasks
            .values()
            .filter(|task| task.state == TaskState::Waiting && ready(state, task))
            .map(|task| task.task)
            .collect::<Vec<_>>();
        if unlocked.is_empty() {
            break;
        }
        for task in unlocked {
            if let Some(task) = state.tasks.get_mut(&task) {
                task.state = TaskState::Ready;
            }
        }
    }
}

/// Applies one `neha.task.created` event.
pub(super) fn apply_created(
    state: &mut State,
    event: &Event,
    data: TaskCreated,
) -> Result<(), String> {
    if !state.groups.contains_key(&data.group) {
        return Err("a Task belongs to a known Group".to_owned());
    }
    if state.tasks.contains_key(&data.task) {
        return Err("a Task is created once".to_owned());
    }
    let message = state
        .messages
        .iter()
        .find(|message| message.id == data.root_message && message.chat == data.group)
        .ok_or("a Task belongs to a root Message of its Group")?;
    let thread = message.thread_id.unwrap_or(message.id);
    if data.state != TaskState::Waiting && data.state != TaskState::Ready {
        return Err("a Task starts waiting or ready".to_owned());
    }
    let task = TaskView {
        task: data.task,
        group: data.group,
        root_message: data.root_message,
        thread,
        owner: data.owner,
        assignee: data.assignee,
        tags: data.tags,
        needs: data.needs,
        state: TaskState::Waiting,
        active_run: None,
        claimed_by: None,
        created: event.at,
        changed_seq: event.seq,
    };
    state.tasks.insert(data.task, task);
    unlock(state);
    Ok(())
}

/// Applies one `neha.task.updated` event.
pub(super) fn apply_updated(
    state: &mut State,
    event: &Event,
    data: TaskUpdated,
) -> Result<(), String> {
    let view = state
        .tasks
        .get(&data.task)
        .cloned()
        .ok_or("an updated Task must exist")?;
    let _ = data.assignee;
    if let Some(needs) = &data.needs {
        if needs.contains(&data.task) {
            return Err("a Task cannot need itself".to_owned());
        }
        for need in needs {
            if state
                .tasks
                .get(need)
                .is_none_or(|need| need.group != view.group)
            {
                return Err("a Task depends on a Task in its Group".to_owned());
            }
        }
        if forms_cycle(state, data.task, needs) {
            return Err("a Task's dependencies cannot form a cycle".to_owned());
        }
    }
    let needs_now = data
        .needs
        .clone()
        .unwrap_or_else(|| state.tasks[&data.task].needs.clone());
    let needs_complete = needs_now.iter().all(|need| {
        state
            .tasks
            .get(need)
            .is_some_and(|need| need.state == TaskState::Completed)
    });
    let task = state
        .tasks
        .get_mut(&data.task)
        .ok_or("an updated Task must exist")?;
    if let Some(assignee) = data.assignee {
        task.assignee = Some(assignee);
    }
    if let Some(tags) = data.tags {
        task.tags = tags;
    }
    if let Some(needs) = data.needs {
        task.needs = needs;
    }
    if matches!(task.state, TaskState::Waiting | TaskState::Ready) {
        task.state = if needs_complete {
            TaskState::Ready
        } else {
            TaskState::Waiting
        };
    }
    task.changed_seq = event.seq;
    unlock(state);
    Ok(())
}

/// Applies one `neha.task.state_changed` event.
pub(super) fn apply_state_changed(
    state: &mut State,
    event: &Event,
    data: TaskStateChanged,
) -> Result<(), String> {
    let needs_complete = state.tasks.get(&data.task).is_some_and(|task| {
        task.needs.iter().all(|need| {
            state
                .tasks
                .get(need)
                .is_some_and(|need| need.state == TaskState::Completed)
        })
    });
    let task = state
        .tasks
        .get_mut(&data.task)
        .ok_or("a changed Task must exist")?;
    if task.state == data.state {
        task.changed_seq = event.seq;
        return Ok(());
    }
    let allowed = matches!(
        (task.state, data.state),
        (TaskState::Waiting, TaskState::Ready | TaskState::Canceled)
            | (
                TaskState::Ready,
                TaskState::Waiting | TaskState::Claimed | TaskState::Canceled
            )
            | (
                TaskState::Claimed,
                TaskState::Blocked
                    | TaskState::Completed
                    | TaskState::Failed
                    | TaskState::Ready
                    | TaskState::Canceled
            )
            | (
                TaskState::Blocked,
                TaskState::Claimed | TaskState::Ready | TaskState::Failed | TaskState::Canceled
            )
            | (
                TaskState::Completed | TaskState::Failed,
                TaskState::Ready | TaskState::Waiting
            )
    );
    let allowed = allowed || task.state == TaskState::Ready && data.state == TaskState::Waiting;
    if !allowed {
        // A derived transition may have moved the Task between the command's
        // read and this apply. Record the event without poisoning the record;
        // the projection keeps the state its dependencies justify.
        task.changed_seq = event.seq;
        return Ok(());
    }
    if data.state == TaskState::Claimed && (data.run.is_none() || data.bot.is_none()) {
        return Err("a claimed Task names its Run and Bot".to_owned());
    }
    task.state = match data.state {
        TaskState::Ready if !needs_complete => TaskState::Waiting,
        TaskState::Waiting if needs_complete => TaskState::Ready,
        other => other,
    };
    task.changed_seq = event.seq;
    match data.state {
        TaskState::Claimed | TaskState::Blocked => {
            task.active_run = data.run;
            task.claimed_by = data.bot;
        }
        _ => {
            task.active_run = None;
            task.claimed_by = None;
        }
    }
    unlock(state);
    Ok(())
}

/// Applies one `neha.board.created` event.
pub(super) fn apply_board_created(
    state: &mut State,
    event: &Event,
    data: BoardCreated,
) -> Result<(), String> {
    if state.boards.contains_key(&data.board) {
        return Err("a Board is created once".to_owned());
    }
    state.boards.insert(
        data.board,
        BoardView {
            board: data.board,
            owner: data.owner,
            name: data.name,
            claimants: data.claimants,
            tags: data.tags,
            created: event.at,
        },
    );
    Ok(())
}

/// Applies one `neha.board.updated` event.
pub(super) fn apply_board_updated(
    state: &mut State,
    _event: &Event,
    data: BoardUpdated,
) -> Result<(), String> {
    let board = state
        .boards
        .get_mut(&data.board)
        .ok_or("an updated Board must exist")?;
    if let Some(name) = data.name {
        board.name = name;
    }
    if let Some(claimants) = data.claimants {
        board.claimants = claimants;
    }
    if let Some(tags) = data.tags {
        board.tags = tags;
    }
    Ok(())
}

/// Applies one `neha.board.deleted` event.
pub(super) fn apply_board_deleted(
    state: &mut State,
    _event: &Event,
    data: BoardDeleted,
) -> Result<(), String> {
    state.boards.remove(&data.board);
    for group in state.groups.values_mut() {
        if group.board_id == Some(data.board) {
            group.board_id = None;
        }
    }
    Ok(())
}

/// Applies one `neha.group.board_set` event.
pub(super) fn apply_group_board_set(
    state: &mut State,
    _event: &Event,
    data: GroupBoardSet,
) -> Result<(), String> {
    let group = state
        .groups
        .get_mut(&data.group)
        .ok_or("a Group Board change names its Group")?;
    // A Board that was deleted between the command's check and this apply
    // detaches instead of poisoning the record.
    group.board_id = data.board.filter(|board| state.boards.contains_key(board));
    Ok(())
}

/// Projects a Run standing aside on a person or resuming from one.
pub(super) fn apply_run_waiting(state: &mut State, run: Id, waiting: bool) {
    let Some(task) = state
        .tasks
        .values_mut()
        .find(|task| task.active_run == Some(run))
    else {
        return;
    };
    if waiting && task.state == TaskState::Claimed {
        task.state = TaskState::Blocked;
    } else if !waiting && task.state == TaskState::Blocked {
        task.state = TaskState::Claimed;
    }
}

/// Settles the Task one finished Run was working.
pub(super) fn apply_run_finished(
    state: &mut State,
    run: neha::id::Id,
    status: neha::record::RunStatus,
) {
    let Some(task) = state
        .tasks
        .values_mut()
        .find(|task| task.active_run == Some(run))
    else {
        return;
    };
    match status {
        neha::record::RunStatus::Succeeded => task.state = TaskState::Completed,
        neha::record::RunStatus::Failed => task.state = TaskState::Failed,
        neha::record::RunStatus::Cancelled => task.state = TaskState::Ready,
        _ => return,
    }
    task.active_run = None;
    task.claimed_by = None;
    unlock(state);
}
