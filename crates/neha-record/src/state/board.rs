//! The Task and Board projection.

use neha::id::Id;
use neha::record::{
    Author, BoardArchived, BoardCanvasSaved, BoardCreated, BoardDeleted, BoardGrantRevoked,
    BoardGrantSet, BoardUpdated, Event, GroupBoardSet, GroupMemberRef, GroupPrincipal, GroupRole,
    NotificationScope, TaskCreated, TaskState, TaskStateChanged, TaskTransitionSource, TaskUpdated,
    ThreadArchiveSource, ThreadArchived,
};
use std::collections::HashSet;

use super::{
    BoardView, CanvasView, ColdAccess, GroupMemberView, HasGrants, Lookup, MemoryTombstoneRetire,
    StateAccess, TaskStateTransition, TaskView, optional, present, required,
};

/// The most state transitions a Task keeps in its projected timeline.
pub const MAX_TASK_STATE_HISTORY: usize = 32;

/// Who a recorded transition is attributed to.
///
/// An explicit `source` wins; a historical pre-81 event without one falls back
/// to its author: a User acted, while a Bot alone is the runtime.
fn transition_source(source: Option<TaskTransitionSource>, author: Author) -> TaskTransitionSource {
    source.unwrap_or(match author {
        Author::User(_) => TaskTransitionSource::User,
        Author::Bot(_) => TaskTransitionSource::Runtime,
    })
}

fn transition_actor(source: TaskTransitionSource, author: Author, bot: Option<Id>) -> Option<Id> {
    match source {
        TaskTransitionSource::Runtime => bot,
        TaskTransitionSource::Bot | TaskTransitionSource::User => match author {
            Author::User(id) | Author::Bot(id) => Some(id),
        },
    }
}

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

/// Reclaims the Board Task whose unattended wait an expiry event releases.
///
/// Records written by the N-1 build (the pinned schema 62 reactor and its
/// schema 61 predecessor) were produced by a reactor that did not treat
/// `ApprovalExpired`, `QuestionExpired`, or `CredentialExpired` as
/// Task-relevant. Its reducer unblocked the bound Task
/// while applying the expiry event instead, so those records carry no explicit
/// `TaskStateChanged(Claimed)` before the expiry. The current reactor writes
/// that transition ahead of the expiry event; this compatibility rule then
/// sees an already-`Claimed` Task (or leaves the trailing `hold_draft` that
/// keeps a Task `Blocked` for another child wait as the final state) and is a
/// no-op for new records. It intentionally does not restore the other
/// pre-reactor wait transitions.
pub(super) fn reclaim_expiry_blocked_task<C: ColdAccess>(cold: &mut C, run: Id) {
    let Some(task) = cold
        .tasks()
        .find(|task| task.active_run == Some(run) && task.state == TaskState::Blocked)
        .map(|task| task.task)
    else {
        return;
    };
    let Lookup::Loaded(task) = cold.task_mut(&task) else {
        return;
    };
    task.state = TaskState::Claimed;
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
    if required(
        cold.group_thread(data.group, thread),
        "a Task belongs to a Thread of its Group",
    )?
    .archived_at
    .is_some()
    {
        return Err("a Task cannot be created in an archived Thread".to_owned());
    }
    if !matches!(
        data.state,
        TaskState::Draft | TaskState::Waiting | TaskState::Ready | TaskState::InProgress
    ) {
        return Err("a Task starts draft, waiting, ready, or in_progress".to_owned());
    }
    let initial_state = match data.state {
        TaskState::Draft => TaskState::Draft,
        TaskState::InProgress => {
            let mut needs_complete = true;
            for need in &data.needs {
                needs_complete &= optional(cold.task(need))?
                    .is_some_and(|need| need.state == TaskState::Completed);
            }
            if needs_complete {
                TaskState::InProgress
            } else {
                TaskState::Waiting
            }
        }
        _ => TaskState::Waiting,
    };
    let task = TaskView {
        task: data.task,
        group: data.group,
        root_message: data.root_message,
        origin_message: data.origin_message,
        // `TaskCreated` omits the field for a clean Task; record the resolved
        // fact so the projection stores 0/1 instead of NULL for new Tasks.
        external_taint: Some(data.external_taint.unwrap_or(false)),
        thread,
        title: data.title,
        owner: data.owner,
        assignee: data.assignee,
        tags: data.tags,
        needs: data.needs,
        state: initial_state,
        active_run: None,
        claimed_by: None,
        created: event.at,
        changed_seq: event.seq,
        state_reason: None,
        state_changed_at: Some(event.at),
        work_plan_summary: None,
        state_history: Some(vec![TaskStateTransition {
            seq: event.seq,
            at: event.at,
            from: None,
            to: initial_state,
            source: match event.author {
                Author::User(_) => TaskTransitionSource::User,
                Author::Bot(_) => TaskTransitionSource::Bot,
            },
            actor: match event.author {
                Author::User(id) | Author::Bot(id) => Some(id),
            },
            reason: None,
        }]),
        archived_at: None,
    };
    cold.insert_task(data.task, task);
    unlock(cold);
    if let Lookup::Loaded(task) = cold.task_mut(&data.task)
        && let Some(first) = task
            .state_history
            .as_mut()
            .and_then(|history| history.first_mut())
    {
        first.to = task.state;
    }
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
    if data.clear_title.unwrap_or(false) {
        task.title = None;
    } else if let Some(title) = data.title {
        task.title = Some(title);
    }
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
    task.state_changed_at = Some(event.at);
    let previous = task.state;
    let previous_reason = task.state_reason.clone();
    let source = transition_source(data.source, event.author);
    let actor = transition_actor(source, event.author, data.bot);
    if data.state == TaskState::Claimed && (data.run.is_none() || data.bot.is_none()) {
        return Err("a claimed Task names its Run and Bot".to_owned());
    }
    if data.state == TaskState::Blocked && data.run.is_some() != data.bot.is_some() {
        return Err("a bound blocked Task names both its Run and Bot".to_owned());
    }
    // Schema 81 writers always name a reason on an unbound blocked Task. A
    // historical pre-81 record may carry an unbound blocked transition without
    // one, and replay must keep reading it.
    if data.state == TaskState::Blocked
        && data.run.is_none()
        && data.reason.is_none()
        && data.source.is_some()
    {
        return Err("an unbound blocked Task names its reason".to_owned());
    }
    let effective = match data.state {
        TaskState::Ready if !needs_complete => TaskState::Waiting,
        TaskState::Waiting if needs_complete => TaskState::Ready,
        other => other,
    };
    let reason_changing = data.reason.is_some() && data.reason != previous_reason;
    // `unlock()` flips a dependent from `waiting` to `ready` while applying
    // its prerequisite's completion. The explicit dependent event that follows
    // in the same batch still has to record that transition, so compare with
    // the last recorded state as well as the current one.
    let history_gap = if previous == effective {
        task.state_history
            .as_ref()
            .and_then(|history| history.last())
            .map(|last| last.to)
            .filter(|to| *to != effective)
    } else {
        None
    };
    let record = |task: &mut TaskView| {
        let changed = previous != effective;
        let from = if changed { Some(previous) } else { history_gap };
        if changed || from.is_some() || reason_changing {
            let history = task.state_history.get_or_insert_with(Vec::new);
            history.push(TaskStateTransition {
                seq: event.seq,
                at: event.at,
                from,
                to: effective,
                source,
                actor,
                reason: data.reason.clone(),
            });
            if history.len() > MAX_TASK_STATE_HISTORY {
                let excess = history.len() - MAX_TASK_STATE_HISTORY;
                history.drain(..excess);
            }
        }
        if reason_changing {
            task.state_reason = data.reason.clone();
        } else if changed {
            task.state_reason = match effective {
                TaskState::Claimed
                | TaskState::InProgress
                | TaskState::Ready
                | TaskState::Waiting
                | TaskState::Draft => None,
                _ => data.reason.clone(),
            };
        }
    };
    if task.state == effective {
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
        if data.state == TaskState::Blocked {
            task.active_run = data.run;
            task.claimed_by = data.bot;
        }
        task.state = effective;
        record(task);
        task.changed_seq = event.seq;
        return Ok(());
    }
    if !task.state.can_transition_to(data.state) {
        return Err("a Task changes between allowed states".to_owned());
    }
    task.state = effective;
    record(task);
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

/// Applies one `neha.thread.archived` event, including restoration.
///
/// The Thread is the single archive carrier: a Task bound 1:1 to the Thread
/// mirrors its `archived_at` here in the same transaction and keeps its own
/// lifecycle state unchanged.
pub(super) fn apply_thread_archived<S, C>(
    state: &mut S,
    cold: &mut C,
    event: &Event,
    data: ThreadArchived,
) -> Result<(), String>
where
    S: StateAccess,
    C: ColdAccess,
{
    let Author::User(actor) = event.author else {
        return Err("a Thread is archived by a User".to_owned());
    };
    if event.acting.is_some() || state.user(&actor).is_none() {
        return Err("a Thread archive author must be an existing User".to_owned());
    }
    if !state.is_threaded_container(data.chat) {
        return Err("an archived Thread belongs to a known Group or Board".to_owned());
    }
    if state.container_archived(data.chat) {
        return Err("a Thread cannot change archive state in an archived container".to_owned());
    }
    let (root_author, archived_at) = {
        let thread = required(
            cold.group_thread(data.chat, data.thread),
            "an archived Thread must exist",
        )?;
        (
            thread.author,
            if data.archived {
                Some(thread.archived_at.unwrap_or(event.at))
            } else {
                None
            },
        )
    };
    let bound_task = cold
        .tasks()
        .find(|task| task.group == data.chat && task.thread == data.thread)
        .map(|task| (task.task, task.owner, task.state));
    if data.source == Some(ThreadArchiveSource::Auto) {
        if !data.archived {
            return Err("an automatic Thread archive cannot restore a Thread".to_owned());
        }
        let Some((_, _, task_state)) = bound_task else {
            return Err("an automatic Thread archive requires a bound Task".to_owned());
        };
        if !matches!(task_state, TaskState::Completed | TaskState::Canceled) {
            return Err(
                "only a completed or canceled Task can be archived automatically".to_owned(),
            );
        }
        if state.container_owner(data.chat) != Some(actor) {
            return Err(
                "an automatic Thread archive must be authored by the container owner".to_owned(),
            );
        }
    }
    let role = state.container_role(data.chat, actor);
    let may_post = role.is_some_and(|role| {
        role.includes(neha::record::GroupRole::Post)
            || role.includes(neha::record::GroupRole::Manage)
    });
    let may_manage = role.is_some_and(|role| role.includes(neha::record::GroupRole::Manage));
    if data.archived {
        let owner_or_author = match bound_task {
            Some((_, owner, _)) => owner == actor,
            None => matches!(root_author, Author::User(id) if id == actor),
        };
        let allowed = may_manage || (may_post && owner_or_author);
        if !allowed {
            return Err(
                "only the Task owner, the Thread initiator, or a manager changes its archive state"
                    .to_owned(),
            );
        }
        if let Some((_, _, state)) = bound_task
            && !matches!(state, TaskState::Completed | TaskState::Canceled)
        {
            return Err("only a completed or canceled Task can be archived".to_owned());
        }
    } else if !may_post && !may_manage {
        return Err("only a member who may post restores an archived Thread".to_owned());
    }
    required(
        cold.group_thread_mut(data.chat, data.thread),
        "an archived Thread must exist",
    )?
    .archived_at = archived_at;
    if let Some((task_id, _, _)) = bound_task {
        required(cold.task_mut(&task_id), "an archived Task must exist")?.archived_at = archived_at;
    }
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
            has_archived_tasks: None,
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
/// A save advances the Canvas strictly by one revision.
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
    let current_rev = board.canvas.as_ref().map_or(0, |canvas| canvas.revision);
    if current_rev.checked_add(1) != Some(data.revision) {
        return Err("a Board Canvas save must advance the Canvas by one revision".to_owned());
    }
    board.canvas = Some(CanvasView {
        revision: data.revision,
        content: data.content,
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
    cold.retire_memory_tombstones(MemoryTombstoneRetire::Board(data.board));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ReplayState;
    use crate::state::tests::{a_bot, a_user, event};
    use crate::state::{ColdSnapshot, ColdStore, ReadSet, State, apply_event};
    use neha::record::EventKind;
    use serde_json::json;

    #[test]
    fn board_canvas_saves_advance_revision() {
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
            title: None,
            owner: Id::new(),
            assignee: None,
            tags: Vec::new(),
            needs,
            state,
            active_run: None,
            claimed_by: None,
            created: neha::time::Timestamp::UNIX_EPOCH,
            changed_seq: neha::seq::Seq::ZERO,
            state_reason: None,
            state_history: None,
            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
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

    #[test]
    fn draft_tasks_stay_draft_through_unlock_and_support_titles_and_state_transitions() {
        let mut state = ReplayState::default();
        let (owner, group, root, task, need_root, need_task) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        a_user(&mut state, owner, 1);
        let bot = a_bot(&mut state, owner, 2);
        let author = Author::User(owner);
        state
            .apply(&event(
                EventKind::GroupCreated,
                author,
                json!({"group": group, "owner": owner, "name": "Product"}),
                3,
            ))
            .unwrap();
        for (seq, message, text) in [(4, need_root, "Prereq"), (5, root, "Design spec")] {
            state
                .apply(&event(
                    EventKind::MessageAdded,
                    author,
                    json!({"message": message, "chat": group, "text": text}),
                    seq,
                ))
                .unwrap();
        }
        state
            .apply(&event(
                EventKind::TaskCreated,
                author,
                json!({
                    "task": need_task,
                    "group": group,
                    "root_message": need_root,
                    "owner": owner,
                    "state": "ready",
                    "title": "Prerequisite task",
                }),
                6,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::TaskCreated,
                author,
                json!({
                    "task": task,
                    "group": group,
                    "root_message": root,
                    "owner": owner,
                    "state": "draft",
                    "title": "Draft onboarding flow",
                    "needs": [need_task],
                }),
                7,
            ))
            .unwrap();

        let created = state.cold().task(&task).loaded().unwrap().clone();
        assert_eq!(created.state, TaskState::Draft);
        assert_eq!(created.title.as_deref(), Some("Draft onboarding flow"));

        // Completing a dependency never auto-promotes a Draft Task.
        let run = Id::new();
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({"task": need_task, "state": "claimed", "by": bot, "run": run, "bot": bot}),
                8,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({"task": need_task, "state": "completed", "by": bot}),
                9,
            ))
            .unwrap();
        assert_eq!(
            state.cold().task(&task).loaded().unwrap().state,
            TaskState::Draft,
            "completing dependencies must not promote Draft Tasks"
        );

        // Updating and clearing title works while keeping Draft intact.
        state
            .apply(&event(
                EventKind::TaskUpdated,
                author,
                json!({"task": task, "title": "Onboarding flow v2"}),
                10,
            ))
            .unwrap();
        assert_eq!(
            state.cold().task(&task).loaded().unwrap().title.as_deref(),
            Some("Onboarding flow v2")
        );
        state
            .apply(&event(
                EventKind::TaskUpdated,
                author,
                json!({"task": task, "clear_title": true}),
                11,
            ))
            .unwrap();
        assert_eq!(state.cold().task(&task).loaded().unwrap().title, None);

        // Draft -> Ready -> Claimed -> Draft clears active_run and claimed_by.
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                author,
                json!({"task": task, "state": "ready", "by": owner}),
                12,
            ))
            .unwrap();
        assert_eq!(
            state.cold().task(&task).loaded().unwrap().state,
            TaskState::Ready
        );
        let run2 = Id::new();
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({"task": task, "state": "claimed", "by": bot, "run": run2, "bot": bot}),
                13,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                author,
                json!({"task": task, "state": "draft", "by": owner}),
                14,
            ))
            .unwrap();
        let stepped_back = state.cold().task(&task).loaded().unwrap();
        assert_eq!(stepped_back.state, TaskState::Draft);
        assert_eq!(stepped_back.active_run, None);
        assert_eq!(stepped_back.claimed_by, None);
    }

    #[test]
    fn group_archived_toggles_read_only_access_and_blocks_canvas_saves() {
        let mut state = ReplayState::default();
        let (owner, member, group) = (Id::new(), Id::new(), Id::new());
        a_user(&mut state, owner, 1);
        a_user(&mut state, member, 2);
        let bot = a_bot(&mut state, owner, 3);
        let author = Author::User(owner);
        state
            .apply(&event(
                EventKind::GroupCreated,
                author,
                json!({"group": group, "owner": owner, "name": "Ops"}),
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                author,
                json!({"group": group, "principal": {"kind": "bot", "id": bot}, "role": "post"}),
                5,
            ))
            .unwrap();
        assert!(!state.groups[&group].archived);
        assert!(state.can_act_in_conversation(group, bot, owner));

        // Non-manager cannot archive.
        assert!(
            state
                .apply(&event(
                    EventKind::GroupArchived,
                    Author::User(member),
                    json!({"group": group, "archived": true}),
                    6,
                ))
                .is_err()
        );

        // Manager archives: blocks runs and canvas saves, preserves read access.
        state
            .apply(&event(
                EventKind::GroupArchived,
                author,
                json!({"group": group, "archived": true}),
                6,
            ))
            .unwrap();
        assert!(state.groups[&group].archived);
        assert!(state.container_archived(group));
        assert!(!state.can_act_in_conversation(group, bot, owner));
        assert!(state.reads_container(group, owner));
        assert!(
            state
                .apply(&event(
                    EventKind::GroupCanvasSaved,
                    author,
                    json!({"group": group, "revision": 1, "content": "locked"}),
                    7,
                ))
                .is_err()
        );

        // Restoring re-enables runs and canvas saves.
        state
            .apply(&event(
                EventKind::GroupArchived,
                author,
                json!({"group": group, "archived": false}),
                7,
            ))
            .unwrap();
        assert!(!state.groups[&group].archived);
        assert!(state.can_act_in_conversation(group, bot, owner));
        state
            .apply(&event(
                EventKind::GroupCanvasSaved,
                author,
                json!({"group": group, "revision": 1, "content": "open"}),
                8,
            ))
            .unwrap();
        assert_eq!(
            state.groups[&group].canvas.as_ref().unwrap().content,
            "open"
        );
    }

    #[test]
    fn task_created_records_a_clean_external_taint_fact() {
        let mut state = ReplayState::default();
        let owner = Id::new();
        a_user(&mut state, owner, 1);
        let group = Id::new();
        state
            .apply(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Ops"}),
                2,
            ))
            .unwrap();
        let root = Id::new();
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": root, "chat": group, "text": "work item"}),
                3,
            ))
            .unwrap();
        let clean = Id::new();
        let tainted = Id::new();
        for (task, taint, seq) in [(clean, None, 4), (tainted, Some(true), 5)] {
            let mut data = json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner,
                "state": "ready",
            });
            if let Some(taint) = taint {
                data["external_taint"] = json!(taint);
            }
            state
                .apply(&event(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    data,
                    seq,
                ))
                .unwrap();
        }
        assert_eq!(
            state.task(clean).unwrap().external_taint,
            Some(false),
            "an omitted TaskCreated.external_taint is a known-clean fact"
        );
        assert_eq!(state.task(tainted).unwrap().external_taint, Some(true));
    }
}

#[cfg(test)]
mod honest_lifecycle_tests {
    use super::*;
    use crate::state::ReplayState;
    use crate::state::tests::{a_bot, a_user, event};
    use neha::record::EventKind;
    use neha::seq::Seq;
    use serde_json::json;

    fn a_thread(state: &mut ReplayState, owner: Id, seq: i64) -> (Id, Id) {
        let group = Id::new();
        let thread = Id::new();
        state
            .apply(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Launch"}),
                10,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": thread, "chat": group, "text": "root"}),
                11,
            ))
            .unwrap();
        let _ = seq;
        (group, thread)
    }

    fn a_task(state: &mut ReplayState, owner: Id, group: Id, thread: Id, task: Id) {
        state
            .apply(&event(
                EventKind::TaskCreated,
                Author::User(owner),
                json!({
                    "task": task,
                    "group": group,
                    "root_message": thread,
                    "owner": owner,
                    "state": "ready",
                }),
                12,
            ))
            .unwrap();
    }

    #[test]
    fn history_caps_at_32_and_skips_same_state_rebinds() {
        let mut state = ReplayState::default();
        let owner = Id::new();
        let bot = a_bot(&mut state, owner, 1);
        a_user(&mut state, owner, 2);
        let (group, thread) = a_thread(&mut state, owner, 3);
        let task = Id::new();
        a_task(&mut state, owner, group, thread, task);
        eprintln!("initial state={:?}", state.task(task).unwrap().state);
        let mut seq = 20;
        for _ in 0..40 {
            seq += 1;
            state
                .apply(&event(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    json!({"task": task, "state": "claimed", "run": Id::new(), "bot": bot, "by": owner}),
                    seq,
                ))
                .unwrap();
            seq += 1;
            state
                .apply(&event(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    json!({"task": task, "state": "blocked", "run": Id::new(), "bot": bot, "by": owner, "reason": "waiting"}),
                    seq,
                ))
                .unwrap();
            seq += 1;
            state
                .apply(&event(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    json!({"task": task, "state": "in_progress", "by": owner}),
                    seq,
                ))
                .unwrap();
        }
        // A same-state `claimed -> claimed` rebind with no new reason adds no entry.
        seq += 1;
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({"task": task, "state": "claimed", "run": Id::new(), "bot": bot, "by": owner}),
                seq,
            ))
            .unwrap();
        let view = state.task(task).unwrap();
        eprintln!("before loop state={:?}", view.state);
        let history = view.state_history.as_ref().unwrap();
        assert_eq!(history.len(), MAX_TASK_STATE_HISTORY);
        assert_eq!(view.state_reason, None);
        assert_eq!(history[1].source, TaskTransitionSource::Runtime);
        assert_eq!(history[2].source, TaskTransitionSource::Runtime);
        assert_eq!(history[3].source, TaskTransitionSource::Runtime);
    }

    fn apply_seq(
        state: &mut ReplayState,
        seq: &mut i64,
        kind: EventKind,
        author: Author,
        data: serde_json::Value,
    ) {
        *seq += 1;
        state.apply(&event(kind, author, data, *seq)).unwrap();
    }

    #[test]
    fn timeline_records_unlock_effective_state_and_same_state_blocked_validation() {
        let mut state = ReplayState::default();
        let owner = Id::new();
        let bot = a_bot(&mut state, owner, 1);
        a_user(&mut state, owner, 2);
        let (group, thread) = a_thread(&mut state, owner, 3);
        let mut seq = 20;
        let upstream = Id::new();
        let downstream = Id::new();
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": upstream, "group": group, "root_message": thread,
                "owner": owner, "state": "ready",
            }),
        );
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": downstream, "group": group, "root_message": thread,
                "owner": owner, "state": "ready", "needs": [upstream],
            }),
        );
        let waiting = state.task(downstream).unwrap();
        assert_eq!(waiting.state, TaskState::Waiting);
        assert_eq!(
            waiting.state_history.as_ref().unwrap().last().unwrap().to,
            TaskState::Waiting,
            "a Ready creation with an incomplete need records Waiting"
        );
        // Completing upstream unlocks downstream silently; the explicit
        // downstream event in the same batch must still record waiting -> ready.
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({
                "task": upstream, "state": "completed", "by": owner, "source": "user",
            }),
        );
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({
                "task": downstream, "state": "ready", "by": owner, "source": "runtime",
            }),
        );
        let unlocked = state.task(downstream).unwrap();
        assert_eq!(unlocked.state, TaskState::Ready);
        let last = unlocked.state_history.as_ref().unwrap().last().unwrap();
        assert_eq!(last.from, Some(TaskState::Waiting));
        assert_eq!(last.to, TaskState::Ready);
        assert_eq!(last.source, TaskTransitionSource::Runtime);
        assert_eq!(last.actor, None, "runtime unlock names no actor");

        // A Ready event whose need is incomplete records the effective Waiting.
        let blocker = Id::new();
        let blocked_by_need = Id::new();
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": blocker, "group": group, "root_message": thread,
                "owner": owner, "state": "ready",
            }),
        );
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": blocked_by_need, "group": group, "root_message": thread,
                "owner": owner, "state": "draft", "needs": [blocker],
            }),
        );
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({
                "task": blocked_by_need, "state": "ready", "by": owner, "source": "runtime",
            }),
        );
        let need_blocked = state.task(blocked_by_need).unwrap();
        assert_eq!(need_blocked.state, TaskState::Waiting);
        let last = need_blocked.state_history.as_ref().unwrap().last().unwrap();
        assert_eq!(last.from, Some(TaskState::Draft));
        assert_eq!(last.to, TaskState::Waiting);

        // Same-state Blocked -> Blocked still enforces Run/Bot consistency.
        let bound = Id::new();
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": bound, "group": group, "root_message": thread,
                "owner": owner, "state": "ready",
            }),
        );
        let run = Id::new();
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskStateChanged,
            Author::Bot(bot),
            json!({
                "task": bound, "state": "blocked", "run": run, "bot": bot,
                "by": owner, "reason": "waiting", "source": "runtime",
            }),
        );
        seq += 1;
        let bad = state.apply(&event(
            EventKind::TaskStateChanged,
            Author::Bot(bot),
            json!({
                "task": bound, "state": "blocked", "run": Id::new(),
                "by": owner, "reason": "waiting", "source": "runtime",
            }),
            seq,
        ));
        assert!(
            bad.is_err(),
            "same-state Blocked must still require Run and Bot together"
        );

        // Pre-81 unbound Blocked without a reason replays; schema 81 requires it.
        let historical = Id::new();
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": historical, "group": group, "root_message": thread,
                "owner": owner, "state": "ready",
            }),
        );
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({"task": historical, "state": "blocked", "by": owner}),
        );
        assert_eq!(state.task(historical).unwrap().state, TaskState::Blocked);
        let modern = Id::new();
        apply_seq(
            &mut state,
            &mut seq,
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": modern, "group": group, "root_message": thread,
                "owner": owner, "state": "ready",
            }),
        );
        seq += 1;
        let refused = state.apply(&event(
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({
                "task": modern, "state": "blocked", "by": owner, "source": "user",
            }),
            seq,
        ));
        assert!(
            refused.is_err(),
            "schema 81 unbound Blocked must name its reason"
        );
    }

    #[test]
    fn state_history_source_uses_explicit_source_and_pre81_fallback() {
        let mut state = ReplayState::default();
        let owner = Id::new();
        let bot = a_bot(&mut state, owner, 1);
        a_user(&mut state, owner, 2);
        let (group, thread) = a_thread(&mut state, owner, 3);
        let task = Id::new();
        a_task(&mut state, owner, group, thread, task);
        let view = state.task(task).unwrap();
        assert_eq!(
            view.state_history.as_ref().unwrap()[0].source,
            TaskTransitionSource::User
        );
        // Explicit source wins over the author fallback.
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({"task": task, "state": "in_progress", "by": owner, "source": "runtime"}),
                20,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({"task": task, "state": "blocked", "by": owner, "reason": "need a decision", "source": "bot"}),
                21,
            ))
            .unwrap();
        let view = state.task(task).unwrap();
        assert_eq!(view.state_reason.as_deref(), Some("need a decision"));
        let history = view.state_history.as_ref().unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(history[1].source, TaskTransitionSource::Runtime);
        assert_eq!(history[2].source, TaskTransitionSource::Bot);
        assert_eq!(history[2].reason.as_deref(), Some("need a decision"));
        // A historical pre-81 Bot event without `source` falls back to Runtime.
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({"task": task, "state": "in_progress", "by": owner}),
                22,
            ))
            .unwrap();
        let view = state.task(task).unwrap();
        assert_eq!(
            view.state_history.as_ref().unwrap()[3].source,
            TaskTransitionSource::Runtime
        );
        // A User-authored event without `source` falls back to User.
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::User(owner),
                json!({"task": task, "state": "completed", "by": owner}),
                23,
            ))
            .unwrap();
        let view = state.task(task).unwrap();
        assert_eq!(
            view.state_history.as_ref().unwrap()[4].source,
            TaskTransitionSource::User
        );
        let _ = Seq::ZERO;
    }

    #[test]
    fn task_created_refuses_an_archived_thread() {
        let mut state = ReplayState::default();
        let owner = Id::new();
        a_user(&mut state, owner, 1);
        let (group, thread) = a_thread(&mut state, owner, 2);
        state
            .apply(&event(
                EventKind::ThreadArchived,
                Author::User(owner),
                json!({"chat": group, "thread": thread, "archived": true}),
                12,
            ))
            .unwrap();
        let task = Id::new();
        let error = state
            .apply(&event(
                EventKind::TaskCreated,
                Author::User(owner),
                json!({
                    "task": task,
                    "group": group,
                    "root_message": thread,
                    "owner": owner,
                    "state": "ready",
                }),
                13,
            ))
            .unwrap_err();
        assert!(
            error.contains("archived Thread"),
            "the reducer refuses a Task on an archived Thread: {error}"
        );
        assert!(state.task(task).is_none());
    }

    #[test]
    fn read_role_member_cannot_archive_thread_or_bound_task() {
        let mut state = ReplayState::default();
        let owner = Id::new();
        let member = Id::new();
        a_user(&mut state, owner, 1);
        let (group, _) = a_thread(&mut state, owner, 2);
        a_user(&mut state, member, 12);
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({
                    "group": group,
                    "principal": {"kind": "user", "id": member},
                    "role": "post",
                }),
                13,
            ))
            .unwrap();
        let task_thread = Id::new();
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(member),
                json!({"message": task_thread, "chat": group, "text": "member task"}),
                14,
            ))
            .unwrap();
        let task = Id::new();
        state
            .apply(&event(
                EventKind::TaskCreated,
                Author::User(member),
                json!({
                    "task": task,
                    "group": group,
                    "root_message": task_thread,
                    "owner": member,
                    "state": "ready",
                }),
                15,
            ))
            .unwrap();
        let plain_thread = Id::new();
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(member),
                json!({"message": plain_thread, "chat": group, "text": "member thread"}),
                16,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                json!({
                    "group": group,
                    "principal": {"kind": "user", "id": member},
                    "role": "read",
                }),
                17,
            ))
            .unwrap();
        for (thread, seq) in [(task_thread, 18), (plain_thread, 19)] {
            let error = state
                .apply(&event(
                    EventKind::ThreadArchived,
                    Author::User(member),
                    json!({"chat": group, "thread": thread, "archived": true}),
                    seq,
                ))
                .unwrap_err();
            assert!(
                error.contains("archive state"),
                "a read-only Task owner or Thread initiator must be refused: {error}"
            );
        }
        // A manager keeps archive authority.
        state
            .apply(&event(
                EventKind::ThreadArchived,
                Author::User(owner),
                json!({"chat": group, "thread": plain_thread, "archived": true}),
                20,
            ))
            .unwrap();
        let _ = Seq::ZERO;
    }
    #[test]
    fn automatic_thread_archive_requires_owner_terminal_task_and_archive() {
        let mut state = ReplayState::default();
        let owner = Id::new();
        a_user(&mut state, owner, 1);
        let (group, thread) = a_thread(&mut state, owner, 2);
        let task = Id::new();
        a_task(&mut state, owner, group, thread, task);
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::User(owner),
                json!({"task": task, "state": "completed", "by": owner}),
                13,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ThreadArchived,
                Author::User(owner),
                json!({
                    "chat": group,
                    "thread": thread,
                    "archived": true,
                    "source": "auto",
                }),
                14,
            ))
            .unwrap();
        assert!(
            state
                .cold()
                .thread_value(group, thread)
                .unwrap()
                .archived_at
                .is_some()
        );
        assert!(state.task(task).unwrap().archived_at.is_some());
    }

    #[test]
    fn automatic_thread_archive_refuses_restore_missing_task_and_nonterminal_task() {
        let mut state = ReplayState::default();
        let owner = Id::new();
        a_user(&mut state, owner, 1);
        let (group, thread) = a_thread(&mut state, owner, 2);

        // A plain Thread without a Task never auto-archives.
        let error = state
            .apply(&event(
                EventKind::ThreadArchived,
                Author::User(owner),
                json!({
                    "chat": group,
                    "thread": thread,
                    "archived": true,
                    "source": "auto",
                }),
                13,
            ))
            .unwrap_err();
        assert!(
            error.contains("bound Task"),
            "the reducer refuses an automatic archive without a Task: {error}"
        );

        let task = Id::new();
        a_task(&mut state, owner, group, thread, task);
        // A ready Task cannot auto-archive.
        let error = state
            .apply(&event(
                EventKind::ThreadArchived,
                Author::User(owner),
                json!({
                    "chat": group,
                    "thread": thread,
                    "archived": true,
                    "source": "auto",
                }),
                14,
            ))
            .unwrap_err();
        assert!(
            error.contains("completed or canceled"),
            "the reducer refuses an automatic archive of an active Task: {error}"
        );

        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::User(owner),
                json!({"task": task, "state": "completed", "by": owner}),
                15,
            ))
            .unwrap();
        // Auto never restores a Thread.
        let error = state
            .apply(&event(
                EventKind::ThreadArchived,
                Author::User(owner),
                json!({
                    "chat": group,
                    "thread": thread,
                    "archived": false,
                    "source": "auto",
                }),
                16,
            ))
            .unwrap_err();
        assert!(
            error.contains("cannot restore"),
            "the reducer refuses an automatic restore: {error}"
        );
        assert!(
            state
                .cold()
                .thread_value(group, thread)
                .unwrap()
                .archived_at
                .is_none()
        );
    }

    #[test]
    fn automatic_thread_archive_must_be_authored_by_the_container_owner() {
        let mut state = ReplayState::default();
        let owner = Id::new();
        let member = Id::new();
        a_user(&mut state, owner, 1);
        a_user(&mut state, member, 2);
        let (group, thread) = a_thread(&mut state, owner, 3);
        let task = Id::new();
        // The member owns the Task, but the Group belongs to the owner.
        a_task(&mut state, member, group, thread, task);
        state
            .apply(&event(
                EventKind::TaskStateChanged,
                Author::User(member),
                json!({"task": task, "state": "completed", "by": member}),
                13,
            ))
            .unwrap();
        let error = state
            .apply(&event(
                EventKind::ThreadArchived,
                Author::User(member),
                json!({
                    "chat": group,
                    "thread": thread,
                    "archived": true,
                    "source": "auto",
                }),
                14,
            ))
            .unwrap_err();
        assert!(
            error.contains("container owner"),
            "the reducer refuses an automatic archive authored by a non-owner: {error}"
        );
    }
}
