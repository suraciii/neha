//! The Task and Board projection.

use neha::id::Id;
use neha::record::{
    BoardCreated, BoardDeleted, BoardUpdated, Event, GroupBoardSet, TaskCreated, TaskState,
    TaskStateChanged, TaskUpdated,
};

use super::{BoardView, State, StateAccess, TaskView, required};

/// Whether every dependency of one Task is complete.
fn ready<S: StateAccess>(state: &S, task: &TaskView) -> bool {
    task.needs.iter().all(|need| {
        state
            .task(need)
            .is_some_and(|task| task.state == TaskState::Completed)
    })
}

fn depends_on<S: StateAccess>(
    state: &S,
    from: Id,
    target: Id,
    seen: &mut std::collections::HashSet<Id>,
) -> bool {
    if !seen.insert(from) {
        return false;
    }
    let Some(task) = state.task(&from) else {
        return false;
    };
    task.needs
        .iter()
        .any(|need| *need == target || depends_on(state, *need, target, seen))
}

/// Whether replacing one Task's needs would make a cycle.
pub(crate) fn forms_cycle(state: &State, task: Id, needs: &[Id]) -> bool {
    forms_cycle_access(state, task, needs)
}

fn forms_cycle_access<S: StateAccess>(state: &S, task: Id, needs: &[Id]) -> bool {
    needs
        .iter()
        .any(|need| depends_on(state, *need, task, &mut std::collections::HashSet::new()))
}

/// Recomputes the waiting/ready state of downstream Tasks.
fn unlock<S: StateAccess>(state: &mut S) {
    loop {
        let unlocked = state
            .tasks()
            .filter(|task| task.state == TaskState::Waiting && ready(state, task))
            .map(|task| task.task)
            .collect::<Vec<_>>();
        if unlocked.is_empty() {
            break;
        }
        for task in unlocked {
            if let Some(task) = state.task_mut(&task) {
                task.state = TaskState::Ready;
            }
        }
    }
}

/// Applies one `neha.task.created` event.
pub(super) fn apply_created<S>(
    state: &mut S,
    event: &Event,
    data: TaskCreated,
) -> Result<(), String>
where
    S: StateAccess,
{
    if state.group(&data.group).is_none() {
        return Err("a Task belongs to a known Group".to_owned());
    }
    if state.task(&data.task).is_some() {
        return Err("a Task is created once".to_owned());
    }
    let message = required(
        state.message(data.root_message, data.group),
        "a Task belongs to a root Message of its Group",
    )?;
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
    state.insert_task(data.task, task);
    unlock(state);
    Ok(())
}

/// Applies one `neha.task.updated` event.
pub(super) fn apply_updated<S>(
    state: &mut S,
    event: &Event,
    data: TaskUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let view = state
        .task(&data.task)
        .cloned()
        .ok_or("an updated Task must exist")?;
    if let Some(needs) = &data.needs {
        if needs.contains(&data.task) {
            return Err("a Task cannot need itself".to_owned());
        }
        for need in needs {
            if state.task(need).is_none_or(|need| need.group != view.group) {
                return Err("a Task depends on a Task in its Group".to_owned());
            }
        }
        if forms_cycle_access(state, data.task, needs) {
            return Err("a Task's dependencies cannot form a cycle".to_owned());
        }
    }
    let needs_now = data.needs.clone().unwrap_or_else(|| view.needs.clone());
    let needs_complete = needs_now.iter().all(|need| {
        state
            .task(need)
            .is_some_and(|need| need.state == TaskState::Completed)
    });
    let task = state
        .task_mut(&data.task)
        .ok_or("an updated Task must exist")?;
    if data.clear_assignee.unwrap_or(false) {
        task.assignee = None;
    } else if let Some(assignee) = data.assignee {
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
pub(super) fn apply_state_changed<S>(
    state: &mut S,
    event: &Event,
    data: TaskStateChanged,
) -> Result<(), String>
where
    S: StateAccess,
{
    let needs_complete = state.task(&data.task).is_some_and(|task| {
        task.needs.iter().all(|need| {
            state
                .task(need)
                .is_some_and(|need| need.state == TaskState::Completed)
        })
    });
    let task = state
        .task_mut(&data.task)
        .ok_or("a changed Task must exist")?;
    if task.state == data.state {
        // A Task keeps one binding at a time, and a new binding is a state
        // change even when the state stays `claimed`: a Subagent delivery
        // takes the Task over from the parent Run that ended. Dropping the
        // Run here would leave the Task claimed with no Run that can settle
        // it.
        if data.state == TaskState::Claimed
            && let (Some(run), Some(bot)) = (data.run, data.bot)
        {
            task.active_run = Some(run);
            task.claimed_by = Some(bot);
        }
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
        return Err("a Task changes between allowed states".to_owned());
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
pub(super) fn apply_board_created<S>(
    state: &mut S,
    event: &Event,
    data: BoardCreated,
) -> Result<(), String>
where
    S: StateAccess,
{
    if state.board(&data.board).is_some() {
        return Err("a Board is created once".to_owned());
    }
    state.insert_board(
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
pub(super) fn apply_board_updated<S>(
    state: &mut S,
    _event: &Event,
    data: BoardUpdated,
) -> Result<(), String>
where
    S: StateAccess,
{
    let board = state
        .board_mut(&data.board)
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
pub(super) fn apply_board_deleted<S>(
    state: &mut S,
    _event: &Event,
    data: BoardDeleted,
) -> Result<(), String>
where
    S: StateAccess,
{
    state.remove_board(&data.board);
    state.update_groups_where(
        |_, group| group.board_id == Some(data.board),
        |_, group| group.board_id = None,
    );
    Ok(())
}

/// Applies one `neha.group.board_set` event.
pub(super) fn apply_group_board_set<S>(
    state: &mut S,
    _event: &Event,
    data: GroupBoardSet,
) -> Result<(), String>
where
    S: StateAccess,
{
    // A Board that was deleted between the command's check and this apply
    // detaches instead of poisoning the record.
    let board = data.board.filter(|board| state.board(board).is_some());
    let group = state
        .group_mut(&data.group)
        .ok_or("a Group Board change names its Group")?;
    group.board_id = board;
    Ok(())
}

/// Projects a Run standing aside on a person or resuming from one.
///
/// Releasing a wait returns the Task to `claimed` only when no other Run of the
/// claim still waits. The commit reactor decides the same question for a live
/// commit; this fallback keeps a record written before the reactor (or a
/// replay of one) in the same state. Only the Task's own claim participates: an
/// ordinary Run of the same Thread never blocks a Task nor delays its resumption.
pub(super) fn apply_run_waiting<S: StateAccess>(state: &mut S, run: Id, waiting: bool) {
    let expected = if waiting {
        TaskState::Claimed
    } else {
        TaskState::Blocked
    };
    let Some((task, task_view, group, thread)) = state
        .tasks()
        .find(|task| task.active_run == Some(run))
        .filter(|task| task.state == expected)
        .map(|task| (task.task, task.clone(), task.group, task.thread))
    else {
        return;
    };
    if !waiting {
        let participants = super::task_chain::participant_runs(state, &task_view);
        let another_wait = state.runs().any(|other| {
            other.id != run
                && participants.contains(&other.id)
                && other.status == neha::record::RunStatus::Waiting
                && other.chat == group
                && run_thread(state, other) == thread
        });
        if another_wait {
            return;
        }
    }
    let Some(task) = state.task_mut(&task) else {
        return;
    };
    task.state = if waiting {
        TaskState::Blocked
    } else {
        TaskState::Claimed
    };
}

/// Returns the Thread a Run works from any state projection.
fn run_thread<S: StateAccess>(state: &S, run: &super::RunView) -> Id {
    if let Some(thread) = run.thread_id {
        return thread;
    }
    super::optional(state.message(run.message, run.chat))
        .ok()
        .flatten()
        .and_then(|message| message.thread_id)
        .unwrap_or(run.message)
}

/// Settles the Task one finished Run was working, for a historical record.
///
/// `subagents_pending` is the raw field of the `RunFinished` event: `None`
/// when the record was written before the field existed, and the recorded
/// answer otherwise. The commit reactor now decides every live settlement and
/// writes the explicit `TaskStateChanged` in the same batch, so the fallback
/// only serves records from before that rule: settling a Task the reactor
/// already settled would overwrite its decision, and reading a missing field as
/// `false` would settle a Task that still owns Subagents.
pub(super) fn apply_run_finished<S: StateAccess>(
    state: &mut S,
    run: neha::id::Id,
    status: neha::record::RunStatus,
    subagents_pending: Option<bool>,
) {
    let Some(subagents_pending) = subagents_pending else {
        settle_historical_run_finished(state, run, status);
        return;
    };
    // The field is present: this version wrote the record, and the reactor
    // wrote its Task transition with the same commit. A `true` value means the
    // claim continued, so either way this fallback settles nothing.
    let _ = (run, status, subagents_pending);
}

/// Settles the Task one pre-reactor `RunFinished` was working.
fn settle_historical_run_finished<S: StateAccess>(
    state: &mut S,
    run: neha::id::Id,
    status: neha::record::RunStatus,
) {
    let Some(task) = state
        .tasks()
        .find(|task| task.active_run == Some(run))
        .map(|task| task.task)
    else {
        return;
    };
    let Some(task) = state.task_mut(&task) else {
        return;
    };
    match status {
        // The field did not exist when this record was written, so the Run
        // could not have been holding child deliveries.
        neha::record::RunStatus::Succeeded => task.state = TaskState::Completed,
        neha::record::RunStatus::Failed => task.state = TaskState::Failed,
        neha::record::RunStatus::Cancelled => task.state = TaskState::Ready,
        _ => return,
    }
    task.active_run = None;
    task.claimed_by = None;
    unlock(state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::record::RunStatus;

    fn claimed_task(state: &mut State, run: Id) {
        let task = Id::new();
        state.tasks.insert(
            task,
            TaskView {
                task,
                group: Id::new(),
                root_message: Id::new(),
                thread: Id::new(),
                owner: Id::new(),
                assignee: Some(Id::new()),
                tags: Vec::new(),
                needs: Vec::new(),
                state: TaskState::Claimed,
                active_run: Some(run),
                claimed_by: Some(Id::new()),
                created: neha::time::Timestamp::UNIX_EPOCH,
                changed_seq: neha::seq::Seq::ZERO,
            },
        );
    }

    #[test]
    fn the_fallback_only_settles_a_record_without_the_field() {
        // The reactor decides every settlement of a record this version writes,
        // and records it in the same batch. The end event carries the field, so
        // the fallback must leave the Task to that decision: a `true` value
        // means the claim continued, and any other value means the reactor
        // already settled it (or will, in this batch).
        let run = Id::new();
        let mut state = State::default();
        claimed_task(&mut state, run);
        apply_run_finished(&mut state, run, RunStatus::Succeeded, Some(true));
        let task = state.tasks.values().next().expect("the Task");
        assert_eq!(task.state, TaskState::Claimed);
        assert_eq!(task.active_run, Some(run));

        let run = Id::new();
        let mut state = State::default();
        claimed_task(&mut state, run);
        apply_run_finished(&mut state, run, RunStatus::Succeeded, Some(false));
        let task = state.tasks.values().next().expect("the Task");
        assert_eq!(
            task.state,
            TaskState::Claimed,
            "a present field never falls back to a second settlement"
        );

        // A record written before the field existed still settles here.
        let run = Id::new();
        let mut state = State::default();
        claimed_task(&mut state, run);
        apply_run_finished(&mut state, run, RunStatus::Succeeded, None);
        let task = state.tasks.values().next().expect("the Task");
        assert_eq!(task.state, TaskState::Completed);
        assert_eq!(task.active_run, None);
    }
}
