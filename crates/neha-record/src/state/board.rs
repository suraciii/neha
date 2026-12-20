//! The Task and Board projection.

use neha::id::Id;
use neha::record::{
    Author, BoardArchived, BoardCanvasSaved, BoardCreated, BoardDeleted, BoardGrantRevoked,
    BoardGrantSet, BoardUpdated, Event, GroupBoardSet, GroupMemberRef, GroupPrincipal, GroupRole,
    MAX_BOARD_CANVAS_BYTES, NotificationScope, TaskCreated, TaskState, TaskStateChanged,
    TaskUpdated,
};
use std::collections::HashSet;

use super::{
    BoardView, CanvasView, ColdAccess, GroupMemberView, HasGrants, Lookup, StateAccess, TaskView,
    optional, present, required,
};

/// Whether every dependency of one Task is complete.
fn ready<C: ColdAccess>(cold: &C, task: &TaskView) -> bool {
    // `unlock()` scans every loaded Waiting Task, including ones this batch did
    // not chase dependencies for; an unloaded dependency must read as "not
    // ready" rather than abort a valid commit for an unrelated Task. Keep
    // `.loaded()` here; only the event's own Task and dependency closure use
    // the fail-closed `optional`/`required` helpers below.
    task.needs.iter().all(|need| {
        cold.task(need)
            .loaded()
            .is_some_and(|task| task.state == TaskState::Completed)
    })
}

fn depends_on<C: ColdAccess>(
    cold: &C,
    from: Id,
    target: Id,
    seen: &mut std::collections::HashSet<Id>,
) -> Result<bool, String> {
    if !seen.insert(from) {
        return Ok(false);
    }
    let Some(task) = optional(cold.task(&from))? else {
        return Ok(false);
    };
    for need in &task.needs {
        if *need == target || depends_on(cold, *need, target, seen)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether replacing one Task's needs would make a cycle.
pub fn forms_cycle<C: ColdAccess>(cold: &C, task: Id, needs: &[Id]) -> bool {
    // Preserve the historical boolean surface: an unloaded dependency cannot
    // be proven acyclic, so it fails closed as a cycle.
    forms_cycle_access(cold, task, needs).unwrap_or(true)
}

/// Whether replacing one Task's needs would make a cycle within a SQL-fetched
/// transitive dependency closure map.
pub fn forms_cycle_in_map(
    tasks: &std::collections::HashMap<Id, TaskView>,
    task: Id,
    needs: &[Id],
) -> bool {
    fn depends_on_map(
        tasks: &std::collections::HashMap<Id, TaskView>,
        from: Id,
        target: Id,
        seen: &mut std::collections::HashSet<Id>,
    ) -> bool {
        if !seen.insert(from) {
            return false;
        }
        let Some(view) = tasks.get(&from) else {
            return false;
        };
        view.needs
            .iter()
            .any(|need| *need == target || depends_on_map(tasks, *need, target, seen))
    }
    needs
        .iter()
        .any(|need| depends_on_map(tasks, *need, task, &mut std::collections::HashSet::new()))
}

fn forms_cycle_access<C: ColdAccess>(cold: &C, task: Id, needs: &[Id]) -> Result<bool, String> {
    let mut cycle = false;
    for need in needs {
        cycle |= depends_on(cold, *need, task, &mut std::collections::HashSet::new())?;
    }
    Ok(cycle)
}

/// Recomputes the waiting/ready state of downstream Tasks.
fn unlock<C: ColdAccess>(cold: &mut C) {
    loop {
        let unlocked = cold
            .tasks()
            .filter(|task| task.state == TaskState::Waiting && ready(cold, task))
            .map(|task| task.task)
            .collect::<Vec<_>>();
        if unlocked.is_empty() {
            break;
        }
        for task in unlocked {
            if let Lookup::Loaded(task) = cold.task_mut(&task) {
                task.state = TaskState::Ready;
            }
        }
    }
}

/// Applies one `neha.task.created` event.
pub(super) fn apply_created<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: TaskCreated,
) -> Result<(), String>
where
    S: StateAccess,
    C: super::ColdAccess,
{
    if !state.is_threaded_container(data.group) {
        return Err("a Task belongs to a known Group".to_owned());
    }
    if present(cold.task(&data.task))? {
        return Err("a Task is created once".to_owned());
    }
    let message = required(
        cold.message(data.root_message, data.group),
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
        origin_message: data.origin_message,
        external_taint: data.external_taint,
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
    cold.insert_task(data.task, task);
    unlock(cold);
    Ok(())
}

/// Applies one `neha.task.updated` event.
pub(super) fn apply_updated<S, C>(
    _state: &mut S,
    cold: &mut C,
    event: &Event,
    data: TaskUpdated,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let view = required(cold.task(&data.task), "an updated Task must exist")?.clone();
    if let Some(needs) = &data.needs {
        if needs.contains(&data.task) {
            return Err("a Task cannot need itself".to_owned());
        }
        for need in needs {
            if !matches!(
                optional(cold.task(need))?,
                Some(need) if need.group == view.group
            ) {
                return Err("a Task depends on a Task in its Group".to_owned());
            }
        }
        if forms_cycle_access(cold, data.task, needs)? {
            return Err("a Task's dependencies cannot form a cycle".to_owned());
        }
    }
    let needs_now = data.needs.clone().unwrap_or_else(|| view.needs.clone());
    // Evaluate every dependency: short-circuiting on an incomplete need would
    // hide a later unloaded read from a historical Task in the same list.
    let mut needs_complete = true;
    for need in &needs_now {
        needs_complete &=
            optional(cold.task(need))?.is_some_and(|need| need.state == TaskState::Completed);
    }
    let task = required(cold.task_mut(&data.task), "an updated Task must exist")?;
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
    unlock(cold);
    Ok(())
}

/// Applies one `neha.task.state_changed` event.
pub(super) fn apply_state_changed<S, C>(
    _state: &mut S,
    cold: &mut C,
    event: &Event,
    data: TaskStateChanged,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let current = required(cold.task(&data.task), "a changed Task must exist")?;
    // Evaluate every dependency: short-circuiting on an incomplete need would
    // hide a later unloaded read from a historical Task in the same list.
    let mut needs_complete = true;
    for need in &current.needs {
        needs_complete &=
            optional(cold.task(need))?.is_some_and(|need| need.state == TaskState::Completed);
    }
    let task = required(cold.task_mut(&data.task), "a changed Task must exist")?;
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
            | (TaskState::Completed, TaskState::Ready | TaskState::Waiting)
            | (
                TaskState::Failed,
                TaskState::Ready | TaskState::Waiting | TaskState::Canceled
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
    unlock(cold);
    Ok(())
}

/// Applies one `neha.board.created` event.
pub(super) fn apply_board_created<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: BoardCreated,
) -> Result<(), String>
where
    S: StateAccess,
    C: super::ColdAccess,
{
    if state.board(&data.board).is_some() {
        return Err("a Board is created once".to_owned());
    }
    let mut members = Vec::new();
    if data.standalone {
        if event.author != Author::User(data.owner) {
            return Err("a Board's creator is its Owner".to_owned());
        }
        members.push(GroupMemberView {
            member: GroupMemberRef::User { id: data.owner },
            added_by: None,
            role: GroupRole::Manage,
            subscription: None,
        });
        cold.create_group_threads(data.board);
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
            standalone: data.standalone,
            members,
            everyone: None,
            archived: false,
            canvas: None,
            canvas_present: None,
            deleted_bots: Vec::new(),
            description: data.description,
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
    if data.clear_description {
        board.description = None;
    } else if let Some(description) = data.description {
        board.description = Some(description);
    }
    Ok(())
}

/// Only a manager of a standalone Board may change its Grants or archive it.
fn board_manager<S: StateAccess>(state: &S, event: &Event, id: Id) -> Result<Id, String> {
    let Author::User(actor) = event.author else {
        return Err("a Board is managed by a User".to_owned());
    };
    let board = state
        .board(&id)
        .filter(|board| board.standalone)
        .ok_or("a standalone Board must exist")?;
    if state.user(&actor).is_none() || !board.grants().can_manage(actor) {
        return Err("only a Board manager changes its Grants or archive state".to_owned());
    }
    Ok(actor)
}

/// Applies one `neha.board.grant_set` event.
pub(super) fn apply_board_grant_set<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: BoardGrantSet,
) -> Result<(), String> {
    let actor = board_manager(state, event, data.board)?;
    data.validate().map_err(|error| error.to_string())?;
    match data.principal {
        GroupPrincipal::User { id } if state.user(&id).is_none() => {
            return Err("a Board User must exist".to_owned());
        }
        GroupPrincipal::Bot { id } if state.can_use_bot(id, actor).is_none() => {
            return Err("a Board Bot needs its adder's Bot Access".to_owned());
        }
        _ => {}
    }
    let board = state
        .board_mut(&data.board)
        .expect("the manager's Board exists");
    let Some(member) = data.principal.as_member() else {
        board.everyone = Some(data.role);
        return Ok(());
    };
    if member == (GroupMemberRef::User { id: board.owner }) {
        return Err("the Board Owner's role is implicit".to_owned());
    }
    if let Some(grant) = board
        .members
        .iter_mut()
        .find(|grant| grant.member == member)
    {
        grant.role = data.role;
    } else {
        board.members.push(GroupMemberView {
            member,
            added_by: Some(actor),
            role: data.role,
            subscription: None,
        });
    }
    Ok(())
}

/// Applies one `neha.board.grant_revoked` event.
pub(super) fn apply_board_grant_revoked<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: BoardGrantRevoked,
) -> Result<(), String> {
    if let GroupPrincipal::Bot { id } = data.principal {
        // A Bot's own owner (and the manager who added it) may remove it, as
        // in a Group: a departure must not depend on a Board manager being
        // present when the Bot is deleted.
        let board = state
            .board(&data.board)
            .filter(|board| board.standalone)
            .ok_or("a standalone Board must exist")?;
        board_bot_revocation(state, event, board, id)?;
    } else {
        board_manager(state, event, data.board)?;
    }
    let board = state
        .board_mut(&data.board)
        .expect("the manager's Board exists");
    if let Some(member) = data.principal.as_member() {
        if member == (GroupMemberRef::User { id: board.owner }) {
            return Err("the Board Owner's role is implicit".to_owned());
        }
        let index = board
            .members
            .iter()
            .position(|grant| grant.member == member)
            .ok_or("a revoked Board member holds a Grant")?;
        board.members.remove(index);
        if let GroupMemberRef::Bot { id } = member {
            board.claimants.retain(|claimant| *claimant != id);
        }
    } else {
        board
            .everyone
            .take()
            .ok_or("everyone holds no Board Grant")?;
    }
    Ok(())
}

/// Whether one User may remove one Bot's Grant from a standalone Board.
fn board_bot_revocation<S: StateAccess>(
    state: &S,
    event: &Event,
    board: &BoardView,
    bot: Id,
) -> Result<(), String> {
    let Author::User(actor) = event.author else {
        return Err("a Board Grant is revoked by a User".to_owned());
    };
    if state.user(&actor).is_none() {
        return Err("a Board Grant's author must exist".to_owned());
    }
    let removed = board
        .members
        .iter()
        .find(|grant| grant.member == GroupMemberRef::Bot { id: bot });
    if board.grants().can_manage(actor)
        || state.bot(&bot).is_some_and(|view| view.owner == actor)
        || removed.and_then(|grant| grant.added_by) == Some(actor)
    {
        Ok(())
    } else {
        Err("this User cannot revoke the Board Bot".to_owned())
    }
}

/// Applies one `neha.board.archived` event, including restoration.
pub(super) fn apply_board_archived<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: BoardArchived,
) -> Result<(), String> {
    board_manager(state, event, data.board)?;
    state
        .board_mut(&data.board)
        .expect("the manager's Board exists")
        .archived = data.archived;
    Ok(())
}

/// Saves the next revision of a Board's shared Markdown Canvas.
///
/// Current saves omit `doc` and advance the Canvas strictly by one revision,
/// mirroring `GroupCanvasSaved`. Legacy multi-document records that still carry
/// `doc` fold monotonically onto the single Canvas so existing Space records
/// replay cleanly.
pub(super) fn apply_board_canvas_saved<S: StateAccess>(
    state: &mut S,
    event: &Event,
    data: BoardCanvasSaved,
) -> Result<(), String> {
    if !state.can_save_board_canvas(data.board, event.author, event.acting) {
        return Err("only a Board writer saves an active Board's Canvas".to_owned());
    }
    let board = state
        .board_mut(&data.board)
        .expect("the writer's Board exists");
    let current = board.canvas.as_ref();
    let current_rev = current.map_or(0, |canvas| canvas.revision);
    let (revision, content) = match data.doc.as_deref().map(str::trim) {
        None => {
            if current_rev.checked_add(1) != Some(data.revision) {
                return Err(
                    "a Board Canvas save must advance the Canvas by one revision".to_owned(),
                );
            }
            (data.revision, data.content)
        }
        Some(legacy_doc) => {
            let next_rev = current_rev
                .checked_add(1)
                .ok_or_else(|| "a Board Canvas revision is exhausted".to_owned())?;
            let existing = current.map_or("", |canvas| canvas.content.as_str());
            let folded =
                if legacy_doc.eq_ignore_ascii_case("Overview") || existing.trim().is_empty() {
                    data.content
                } else if data.content.trim().is_empty() {
                    existing.to_owned()
                } else {
                    let candidate = format!("{existing}\n\n## {legacy_doc}\n\n{}", data.content);
                    if candidate.len() <= MAX_BOARD_CANVAS_BYTES {
                        candidate
                    } else {
                        existing.to_owned()
                    }
                };
            (next_rev, folded)
        }
    };
    board.canvas = Some(CanvasView {
        revision,
        content,
        updated_at: event.at,
        updated_by: event.author,
    });
    Ok(())
}

/// Applies one `neha.board.deleted` event.
pub(super) fn apply_board_deleted<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: BoardDeleted,
) -> Result<(), String>
where
    S: StateAccess,
    C: super::ColdAccess,
{
    // Legacy deletion also clears references to an already absent Board.
    if let Some(board) = state.board(&data.board).filter(|board| board.standalone) {
        if event.author != Author::User(board.owner)
            || data.owner.is_some_and(|id| id != board.owner)
        {
            return Err("only the Board Owner deletes a Board".to_owned());
        }
        if data.members != board.grants().user_ids() || data.was_public != board.everyone.is_some()
        {
            return Err("a deleted Board names its former readers".to_owned());
        }
        if state
            .chat_runs_index(&data.board)
            .is_some_and(|runs| !runs.working.is_empty() || !runs.waiting.is_empty())
        {
            return Err("a deleted Board has no active Runs".to_owned());
        }
        let chats = HashSet::from([data.board]);
        cold.remove_messages_in_chats(&chats, event.seq);
        cold.remove_files_in_chats(&chats, event.seq);
        cold.remove_group_threads(data.board);
        state.remove_chat_runs(&data.board);
        cold.retain_tasks(|_, task| task.group != data.board);
        cold.retain_approvals(|_, approval| approval.chat != data.board);
        state.retain_questions(|_, question| question.chat != data.board);
        cold.retain_questions(|_, question| question.chat != data.board);
        cold.retain_vault_requests(|_, request| request.chat != data.board);
        cold.retain_compactions(|(chat, _, _), _| *chat != data.board);
    }
    state.retain_notification_mutes(|(_, scope), _| {
        *scope != (NotificationScope::Board { board: data.board })
    });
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
/// This is the fallback for records written before the commit reactor existed;
/// it reads the binding alone, which is the same in Hot state and in a replay.
/// Whether another Run of the claim still waits is not something a reducer can
/// answer from resident Runs, so it never decides that: the reactor reads the
/// whole claim for every record this version commits and writes the explicit
/// `TaskStateChanged`, including the explicit `blocked` record that follows a
/// release which leaves another participant waiting.
pub(super) fn apply_run_waiting<S: StateAccess, C: ColdAccess>(
    _state: &mut S,
    cold: &mut C,
    run: Id,
    waiting: bool,
) {
    let expected = if waiting {
        TaskState::Claimed
    } else {
        TaskState::Blocked
    };
    let Some(task) = cold
        .tasks()
        .find(|task| task.active_run == Some(run))
        .filter(|task| task.state == expected)
        .map(|task| task.task)
    else {
        return;
    };
    let Lookup::Loaded(task) = cold.task_mut(&task) else {
        return;
    };
    task.state = if waiting {
        TaskState::Blocked
    } else {
        TaskState::Claimed
    };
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
pub(super) fn apply_run_finished<S: StateAccess, C: ColdAccess>(
    state: &mut S,
    cold: &mut C,
    run: neha::id::Id,
    status: neha::record::RunStatus,
    subagents_pending: Option<bool>,
) {
    let Some(subagents_pending) = subagents_pending else {
        settle_historical_run_finished(state, cold, run, status);
        return;
    };
    // The field is present: this version wrote the record, and the reactor
    // wrote its Task transition with the same commit. A `true` value means the
    // claim continued, so either way this fallback settles nothing.
    let _ = (run, status, subagents_pending);
}

/// Settles the Task one pre-reactor `RunFinished` was working.
fn settle_historical_run_finished<S: StateAccess, C: ColdAccess>(
    _state: &mut S,
    cold: &mut C,
    run: neha::id::Id,
    status: neha::record::RunStatus,
) {
    let Some(task) = cold
        .tasks()
        .find(|task| task.active_run == Some(run))
        .map(|task| task.task)
    else {
        return;
    };
    let Lookup::Loaded(task) = cold.task_mut(&task) else {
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
    unlock(cold);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ReplayState;
    use crate::state::tests::{a_bot, a_user, event};
    use crate::state::{ColdSnapshot, ColdStore, ReadSet, State, apply_event};
    use neha::record::{EventKind, RunStatus};
    use serde_json::json;

    #[test]
    fn board_canvas_saves_advance_revision_and_fold_legacy_named_docs() {
        let mut state = ReplayState::default();
        let (owner, board) = (Id::new(), Id::new());
        a_user(&mut state, owner, 1);
        let author = Author::User(owner);
        state
            .apply(&event(
                EventKind::BoardCreated,
                author,
                json!({
                    "board": board, "owner": owner, "name": "Team", "standalone": true,
                    "claimants": [], "tags": [],
                }),
                3,
            ))
            .unwrap();
        let save = |actor, id, revision: u64, content: &str, seq| {
            event(
                EventKind::BoardCanvasSaved,
                Author::User(actor),
                json!({
                    "board": id, "revision": revision, "content": content,
                }),
                seq,
            )
        };
        for rejected in [
            save(owner, Id::new(), 1, "unknown", 5),
            save(owner, board, 2, "gap", 5),
        ] {
            assert!(state.apply(&rejected).is_err());
        }
        assert!(state.boards[&board].canvas.is_none());
        state.apply(&save(owner, board, 1, "first", 5)).unwrap();
        for revision in [1, 3] {
            assert!(
                state
                    .apply(&save(owner, board, revision, "invalid", 6))
                    .is_err()
            );
        }
        let mut update = save(owner, board, 2, "second", 6);
        update.at = neha::time::Timestamp::from_microseconds(500).unwrap();
        state.apply(&update).unwrap();
        let canvas = state.boards[&board].canvas.as_ref().unwrap();
        assert_eq!(canvas.revision, 2);
        assert_eq!(canvas.content, "second");
        assert_eq!(canvas.updated_at, update.at);

        // Legacy multi-document records fold cleanly onto the single Canvas.
        let legacy_board = Id::new();
        state
            .apply(&event(
                EventKind::BoardCreated,
                author,
                json!({
                    "board": legacy_board, "owner": owner, "name": "Legacy", "standalone": true,
                    "claimants": [], "tags": [],
                }),
                7,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BoardCanvasSaved,
                author,
                json!({"board": legacy_board, "doc": "Overview", "revision": 1, "content": "Intro"}),
                8,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BoardCanvasSaved,
                author,
                json!({"board": legacy_board, "doc": "Spec", "revision": 1, "content": "Details"}),
                9,
            ))
            .unwrap();
        let folded = state.boards[&legacy_board].canvas.as_ref().unwrap();
        assert_eq!(folded.revision, 2);
        assert_eq!(folded.content, "Intro\n\n## Spec\n\nDetails");
    }

    #[test]
    fn board_canvas_bot_saves_require_the_bot_grant_and_a_writing_acting_user() {
        let mut state = ReplayState::default();
        let (owner, writer, board) = (Id::new(), Id::new(), Id::new());
        a_user(&mut state, owner, 1);
        a_user(&mut state, writer, 2);
        let bot = a_bot(&mut state, owner, 3);
        let author = Author::User(owner);
        state
            .apply(&event(
                EventKind::BoardCreated,
                author,
                json!({
                    "board": board, "owner": owner, "name": "Team", "standalone": true,
                    "claimants": [], "tags": [],
                }),
                5,
            ))
            .unwrap();
        let save = |user, revision| {
            let mut edit = event(
                EventKind::BoardCanvasSaved,
                Author::Bot(bot),
                json!({
                    "board": board, "revision": revision, "content": "Plan",
                }),
                8,
            );
            edit.acting = Some(user);
            edit
        };
        assert!(
            state.apply(&save(owner, 1)).is_err(),
            "the Bot needs a Board Grant"
        );
        for (seq, kind, id, role) in [(6, "user", writer, "read"), (7, "bot", bot, "post")] {
            state
                .apply(&event(
                    EventKind::BoardGrantSet,
                    author,
                    json!({
                        "board": board, "principal": {"kind":kind, "id": id}, "role": role,
                    }),
                    seq,
                ))
                .unwrap();
        }
        assert!(
            state.apply(&save(writer, 1)).is_err(),
            "the acting User must be able to post"
        );
        state
            .apply(&event(
                EventKind::BoardGrantSet,
                author,
                json!({
                    "board": board, "principal": {"kind": "user", "id": writer}, "role": "post",
                }),
                9,
            ))
            .unwrap();
        state.apply(&save(writer, 1)).unwrap();
        assert_eq!(
            state.boards[&board].canvas.as_ref().unwrap().updated_by,
            Author::Bot(bot)
        );
        state.apply(&save(owner, 2)).unwrap();
        assert_eq!(state.boards[&board].canvas.as_ref().unwrap().revision, 2);
    }

    #[test]
    fn a_post_writer_saves_the_board_canvas() {
        let mut state = ReplayState::default();
        let (owner, writer, reader, board) = (Id::new(), Id::new(), Id::new(), Id::new());
        for (id, seq) in [(owner, 1), (writer, 2), (reader, 3)] {
            a_user(&mut state, id, seq);
        }
        let author = Author::User(owner);
        state
            .apply(&event(
                EventKind::BoardCreated,
                author,
                json!({
                    "board": board, "owner": owner, "name": "Team", "standalone": true,
                    "claimants": [], "tags": [],
                }),
                4,
            ))
            .unwrap();
        for (seq, id, role) in [(5, writer, "post"), (6, reader, "read")] {
            state
                .apply(&event(
                    EventKind::BoardGrantSet,
                    author,
                    json!({
                        "board": board, "principal": {"kind": "user", "id": id}, "role": role,
                    }),
                    seq,
                ))
                .unwrap();
        }
        let save = |actor, revision, seq| {
            event(
                EventKind::BoardCanvasSaved,
                Author::User(actor),
                json!({
                    "board": board, "revision": revision, "content": "Plan",
                }),
                seq,
            )
        };
        assert!(
            state.apply(&save(reader, 1, 7)).is_err(),
            "a read-only User cannot save the Canvas"
        );
        state.apply(&save(writer, 1, 7)).unwrap();
        assert_eq!(
            state.boards[&board].canvas.as_ref().unwrap().updated_by,
            Author::User(writer),
            "the Post User's save names that User"
        );
        state.apply(&save(writer, 2, 8)).unwrap();
        assert_eq!(state.boards[&board].canvas.as_ref().unwrap().revision, 2);
    }

    #[test]
    fn board_grants_reject_invalid_principals_and_owner_changes() {
        let mut state = ReplayState::default();
        let (owner, stranger, board) = (Id::new(), Id::new(), Id::new());
        a_user(&mut state, owner, 1);
        a_user(&mut state, stranger, 2);
        let bot = a_bot(&mut state, owner, 3);
        let author = Author::User(owner);
        state
            .apply(&event(
                EventKind::BoardCreated,
                author,
                json!({
                    "board": board, "owner": owner, "standalone": true, "name": "Team",
                    "claimants": [], "tags": [],
                }),
                5,
            ))
            .unwrap();
        let owner_grant = json!({"kind": "user", "id": owner});
        let before = state.boards[&board].clone();
        for (principal, role) in [
            (owner_grant.clone(), "post"),
            (json!({"kind":"user", "id": Id::new()}), "post"),
            (json!({"kind":"bot", "id": bot}), "read"),
            (json!({"kind":"bot", "id": bot}), "manage"),
            (json!({"kind":"bot", "id": Id::new()}), "post"),
            (json!({"kind":"everyone"}), "manage"),
        ] {
            assert!(
                state
                    .apply(&event(
                        EventKind::BoardGrantSet,
                        author,
                        json!({
                            "board": board, "principal": principal, "role": role,
                        }),
                        6
                    ))
                    .is_err()
            );
        }
        assert!(
            state
                .apply(&event(
                    EventKind::BoardGrantRevoked,
                    author,
                    json!({
                        "board": board, "principal": owner_grant,
                    }),
                    6
                ))
                .is_err()
        );
        let everyone = json!({"kind": "everyone"});
        for (kind, mut data) in [
            (
                EventKind::BoardGrantSet,
                json!({"principal": everyone, "role": "read"}),
            ),
            (EventKind::BoardGrantRevoked, json!({"principal": everyone})),
            (EventKind::BoardArchived, json!({"archived": true})),
        ] {
            data["board"] = json!(board);
            assert!(
                state
                    .apply(&event(kind, Author::User(stranger), data.clone(), 6))
                    .is_err()
            );
            data["board"] = json!(Id::new());
            assert!(state.apply(&event(kind, author, data, 6)).is_err());
        }
        assert_eq!(state.boards[&board], before);
    }

    fn claimed_task(state: &mut ReplayState, run: Id) -> Id {
        let task = Id::new();
        state.cold_mut().insert_task(
            task,
            TaskView {
                task,
                group: Id::new(),
                root_message: Id::new(),
                origin_message: None,
                external_taint: None,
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
        task
    }

    #[test]
    fn the_fallback_only_settles_a_record_without_the_field() {
        // The reactor decides every settlement of a record this version writes,
        // and records it in the same batch. The end event carries the field, so
        // the fallback must leave the Task to that decision: a `true` value
        // means the claim continued, and any other value means the reactor
        // already settled it (or will, in this batch).
        let run = Id::new();
        let mut state = ReplayState::default();
        let task_id = claimed_task(&mut state, run);
        let (hot, cold) = state.parts_mut();
        apply_run_finished(hot, cold, run, RunStatus::Succeeded, Some(true));
        let task = state.task(task_id).expect("the Task");
        assert_eq!(task.state, TaskState::Claimed);
        assert_eq!(task.active_run, Some(run));

        let run = Id::new();
        let mut state = ReplayState::default();
        let task_id = claimed_task(&mut state, run);
        let (hot, cold) = state.parts_mut();
        apply_run_finished(hot, cold, run, RunStatus::Succeeded, Some(false));
        let task = state.task(task_id).expect("the Task");
        assert_eq!(
            task.state,
            TaskState::Claimed,
            "a present field never falls back to a second settlement"
        );

        // A record written before the field existed still settles here.
        let run = Id::new();
        let mut state = ReplayState::default();
        let task_id = claimed_task(&mut state, run);
        let (hot, cold) = state.parts_mut();
        apply_run_finished(hot, cold, run, RunStatus::Succeeded, None);
        let task = state.task(task_id).expect("the Task");
        assert_eq!(task.state, TaskState::Completed);
        assert_eq!(task.active_run, None);
    }

    #[test]
    fn a_leaving_board_owner_leaves_the_board_manageable() {
        let mut state = ReplayState::default();
        let space_owner = Id::new();
        let leaving = Id::new();
        let heir = Id::new();
        let early = Id::new();
        let board = Id::new();
        let empty_board = Id::new();
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(space_owner),
                json!({"display_name": "Owner", "is_admin": true}),
                1,
            ))
            .unwrap();
        for (id, seq) in [(leaving, 2), (heir, 3), (early, 4)] {
            a_user(&mut state, id, seq);
        }
        state
            .apply(&event(
                EventKind::BoardCreated,
                Author::User(leaving),
                json!({
                    "board": board, "owner": leaving, "name": "Launch", "standalone": true,
                    "claimants": [], "tags": [],
                }),
                5,
            ))
            .unwrap();
        for (id, role, seq) in [(heir, "manage", 6), (early, "post", 7)] {
            state
                .apply(&event(
                    EventKind::BoardGrantSet,
                    Author::User(leaving),
                    json!({
                        "board": board, "principal": {"kind": "user", "id": id}, "role": role,
                    }),
                    seq,
                ))
                .unwrap();
        }
        // A strictly private solo Board (no other User Grant and everyone == None)
        // is deleted when its Owner leaves instead of transferring private content
        // to the Space Owner. A public Board with no explicit remaining User falls
        // back to the Space Owner, and a shared Board where the Space Owner held
        // Read/Post promotes their row to Manage cleanly.
        let public_board = Id::new();
        let owner_read_board = Id::new();
        state
            .apply(&event(
                EventKind::BoardCreated,
                Author::User(leaving),
                json!({
                    "board": empty_board, "owner": leaving, "name": "Solo", "standalone": true,
                    "claimants": [], "tags": [],
                }),
                8,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BoardCreated,
                Author::User(leaving),
                json!({
                    "board": public_board, "owner": leaving, "name": "Public", "standalone": true,
                    "claimants": [], "tags": [],
                }),
                9,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BoardGrantSet,
                Author::User(leaving),
                json!({
                    "board": public_board, "principal": {"kind": "everyone"}, "role": "read",
                }),
                10,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BoardCreated,
                Author::User(leaving),
                json!({
                    "board": owner_read_board, "owner": leaving, "name": "SharedWithOwner", "standalone": true,
                    "claimants": [], "tags": [],
                }),
                11,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BoardGrantSet,
                Author::User(leaving),
                json!({
                    "board": owner_read_board, "principal": {"kind": "user", "id": space_owner}, "role": "read",
                }),
                12,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::UserRemoved,
                Author::User(leaving),
                json!({"user": leaving, "owner": space_owner}),
                13,
            ))
            .unwrap();

        let inherited = &state.boards[&board];
        assert_eq!(inherited.owner, heir, "the earliest manager succeeds");
        assert!(
            !inherited
                .members
                .iter()
                .any(|grant| grant.member == GroupMemberRef::User { id: leaving }),
            "the departing User loses every Board Grant"
        );
        assert_eq!(
            state.container_role(board, heir),
            Some(GroupRole::Manage),
            "the successor manages the Board"
        );
        assert!(
            !state.boards.contains_key(&empty_board),
            "a strictly private solo Board is deleted with its Owner"
        );
        assert_eq!(state.boards[&public_board].owner, space_owner);
        assert_eq!(
            state.container_role(public_board, space_owner),
            Some(GroupRole::Manage),
            "a public Board with no explicit remaining member falls back to the Space Owner"
        );
        let owner_inherited = &state.boards[&owner_read_board];
        assert_eq!(owner_inherited.owner, space_owner);
        let owner_rows: Vec<_> = owner_inherited
            .members
            .iter()
            .filter(|grant| grant.member == GroupMemberRef::User { id: space_owner })
            .collect();
        assert_eq!(owner_rows.len(), 1);
        assert_eq!(
            owner_rows[0].role,
            GroupRole::Manage,
            "a Space Owner successor's existing Read/Post row is promoted to Manage"
        );
        assert_eq!(
            state.container_role(board, space_owner),
            None,
            "the Space Owner gains no Grant on a Board they were not given"
        );
    }

    #[test]
    fn a_leaving_plain_board_member_loses_its_grant_without_changing_the_owner() {
        let mut state = ReplayState::default();
        let space_owner = Id::new();
        let owner = Id::new();
        let leaving = Id::new();
        let board = Id::new();
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(space_owner),
                json!({"display_name": "Owner", "is_admin": true}),
                1,
            ))
            .unwrap();
        a_user(&mut state, owner, 2);
        a_user(&mut state, leaving, 3);
        state
            .apply(&event(
                EventKind::BoardCreated,
                Author::User(owner),
                json!({
                    "board": board, "owner": owner, "name": "Launch", "standalone": true,
                    "claimants": [], "tags": [],
                }),
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BoardGrantSet,
                Author::User(owner),
                json!({
                    "board": board, "principal": {"kind": "user", "id": leaving}, "role": "post",
                }),
                5,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::UserRemoved,
                Author::User(leaving),
                json!({"user": leaving, "owner": space_owner}),
                6,
            ))
            .unwrap();
        assert_eq!(state.boards[&board].owner, owner);
        assert!(
            !state.boards[&board]
                .members
                .iter()
                .any(|grant| grant.member == GroupMemberRef::User { id: leaving })
        );
        assert_eq!(
            state.container_role(board, owner),
            Some(GroupRole::Manage),
            "the Board stays manageable by its Owner"
        );
    }

    fn task_fixture(task: Id, group: Id, needs: Vec<Id>, state: TaskState) -> TaskView {
        TaskView {
            task,
            group,
            root_message: Id::new(),
            origin_message: None,
            external_taint: None,
            thread: Id::new(),
            owner: Id::new(),
            assignee: None,
            tags: Vec::new(),
            needs,
            state,
            active_run: None,
            claimed_by: None,
            created: neha::time::Timestamp::UNIX_EPOCH,
            changed_seq: neha::seq::Seq::ZERO,
        }
    }

    #[test]
    fn unloaded_task_dependencies_fail_closed_in_task_reducers() {
        let group = Id::new();
        let task = Id::new();
        let absent = Id::new();
        let unloaded = Id::new();
        let snapshot = ColdSnapshot {
            tasks: std::collections::BTreeMap::from([(
                task,
                task_fixture(task, group, vec![absent, unloaded], TaskState::Waiting),
            )]),
            ..ColdSnapshot::default()
        };
        let mut read_set = ReadSet::default();
        read_set.insert_task(task);
        read_set.insert_task(absent);
        let mut state = State::default();
        let mut cold = ColdStore::from_snapshot(snapshot, read_set);

        // A Task update without a new dependency list still evaluates every
        // existing dependency: the loaded-but-absent first need must not hide
        // the later unloaded need from the fail-closed read.
        let updated = event(
            EventKind::TaskUpdated,
            Author::User(Id::new()),
            json!({"task": task, "tags": ["ops"]}),
            2,
        );
        let error = apply_event(&mut state, &mut cold, &updated).unwrap_err();
        assert!(
            error.contains("reducer read set omitted Tasks"),
            "the updated Task rejects an unloaded dependency: {error}"
        );

        // The same non-short-circuit rule holds for a state change.
        let changed = event(
            EventKind::TaskStateChanged,
            Author::User(Id::new()),
            json!({"task": task, "state": "canceled", "by": Id::new()}),
            3,
        );
        let error = apply_event(&mut state, &mut cold, &changed).unwrap_err();
        assert!(
            error.contains("reducer read set omitted Tasks"),
            "the changed Task rejects an unloaded dependency: {error}"
        );

        // The public boolean wrapper fails closed on an unloaded dependency.
        assert!(
            forms_cycle(&cold, task, &[unloaded]),
            "an unloaded dependency cannot be proven acyclic"
        );
        assert!(
            !forms_cycle(&cold, task, &[absent]),
            "a loaded absence proves no cycle"
        );
    }

    #[test]
    fn a_task_creation_rejects_an_unloaded_task_identity() {
        let mut replay = ReplayState::default();
        let owner = Id::new();
        a_user(&mut replay, owner, 1);
        let group = Id::new();
        replay
            .apply(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Ops"}),
                2,
            ))
            .unwrap();
        let root = Id::new();
        replay
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": root,
                    "chat": group,
                    "text": "task root",
                    "mentions": [],
                    "all_bots": false,
                }),
                3,
            ))
            .unwrap();
        let snapshot = replay.cold_snapshot();
        let mut state = replay.hot().clone();
        let mut cold =
            ColdStore::from_snapshot(snapshot, ReadSet::default().with_message(root, group));
        let created = event(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": Id::new(),
                "group": group,
                "root_message": root,
                "owner": owner,
                "state": "ready",
            }),
            4,
        );
        let error = apply_event(&mut state, &mut cold, &created).unwrap_err();
        assert!(
            error.contains("reducer read set omitted Tasks"),
            "an unloaded Task identity must not be created over: {error}"
        );
    }

    #[test]
    fn unlock_tolerates_waiting_tasks_whose_needs_are_not_loaded() {
        let group = Id::new();
        let waiting = Id::new();
        let changed = Id::new();
        let unloaded_need = Id::new();
        let snapshot = ColdSnapshot {
            tasks: std::collections::BTreeMap::from([
                (
                    waiting,
                    task_fixture(waiting, group, vec![unloaded_need], TaskState::Waiting),
                ),
                (
                    changed,
                    task_fixture(changed, group, Vec::new(), TaskState::Ready),
                ),
            ]),
            ..ColdSnapshot::default()
        };
        // The batch loads only the Task it changes; the unrelated Waiting Task
        // and its dependency are outside the read set, as they are when the
        // unlock scan walks a shared Group.
        let mut read_set = ReadSet::default();
        read_set.insert_task(changed);
        let mut state = State::default();
        let mut cold = ColdStore::from_snapshot(snapshot, read_set);
        let canceled = event(
            EventKind::TaskStateChanged,
            Author::User(Id::new()),
            json!({"task": changed, "state": "canceled", "by": Id::new()}),
            2,
        );
        apply_event(&mut state, &mut cold, &canceled)
            .expect("unrelated Waiting Tasks with unloaded needs do not abort the commit");
        let values = cold.task_values();
        assert_eq!(
            values
                .iter()
                .find(|task| task.task == waiting)
                .expect("the waiting Task")
                .state,
            TaskState::Waiting
        );
        assert_eq!(
            values
                .iter()
                .find(|task| task.task == changed)
                .expect("the changed Task")
                .state,
            TaskState::Canceled
        );
    }
}
