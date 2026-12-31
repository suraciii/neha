//! The Board scheduler: which idle Bot claims which ready Task, one
//! container at a time, under the container's own lock.

use super::*;

/// Claims ready Tasks for eligible Bots and records each claim with its Run.
pub(super) async fn schedule_ready(context: &BoardEnv<'_>, group: Id) -> Result<Vec<Id>, ApiError> {
    schedule_container(
        context.core.store,
        context.core.state,
        context.core.locks.groups(),
        context.core.runs,
        group,
        context.core.effective_max_concurrent_runs_per_bot(),
    )
    .await
}

/// A Thread belongs to either a Group or a standalone Board. Both serialize
/// claims, membership changes and sends under the same container lock.
pub(crate) async fn schedule_container(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: &crate::commands::GroupLocks,
    runs: &neha_bot::run::RunQueue,
    group: Id,
    max_concurrent_runs: u32,
) -> Result<Vec<Id>, ApiError> {
    if take_schedule_failure(group) {
        return Err(ApiError::unavailable(
            "the Board schedule did not run; retry the command",
        ));
    }
    let _group_lock = groups.lock_many(&[group]).await;
    schedule_container_locked(store, state, runs, group, max_concurrent_runs).await
}

/// Returns `(lane_active, total_active_lanes)` for `bot` on `(group, thread)`:
/// - `lane_active`: how many `queued` or `running` Main Runs `bot` currently
///   holds in `(group, thread)` (`0` means this Thread's lane is idle).
/// - `total_active_lanes`: how many distinct `(chat, thread)` Main lanes
///   currently hold a `queued` or `running` Main Run of `bot` (waiting Runs
///   and Subagents are excluded).
async fn bot_main_load(
    store: &neha_record_sql::store::ProjectedStore,
    bot: Id,
    group: Id,
    thread: Option<Id>,
) -> Result<(u64, usize), ApiError> {
    let active = store
        .reader()
        .active_main_runs(bot)
        .await
        .map_err(store_error)?;
    let mut lane_active = 0_u64;
    let mut lanes = HashSet::new();
    for entry in active {
        if entry.chat == group && entry.thread == thread {
            lane_active += 1;
        }
        lanes.insert((entry.chat, entry.thread));
    }
    Ok((lane_active, lanes.len()))
}

/// Returns the distinct `(chat, thread)` lanes currently holding an active
/// Main Run of `bot`.
async fn bot_active_main_lanes(
    store: &neha_record_sql::store::ProjectedStore,
    bot: Id,
) -> Result<HashSet<(Id, Option<Id>)>, ApiError> {
    let active = store
        .reader()
        .active_main_runs(bot)
        .await
        .map_err(store_error)?;
    Ok(active
        .into_iter()
        .map(|entry| (entry.chat, entry.thread))
        .collect())
}

/// Offers one Bot the Ready Tasks it may claim whenever a lane or concurrency
/// slot opens up.
///
/// A Task can turn Ready while its Bot is busy in the same Thread or at its
/// per-Bot concurrency cap elsewhere; no later event in the Task's container
/// wakes it. This pass visits open containers that hold a Ready Task whose
/// Thread lane is idle for `bot` and where `bot` is the assignee or a claimant,
/// oldest Ready Task first, until `bot` reaches `max_concurrent_runs`. Each
/// container is scheduled under its own lock, never two at once.
pub(crate) async fn schedule_for_bot(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: &crate::commands::GroupLocks,
    runs: &neha_bot::run::RunQueue,
    bot: Id,
    max_concurrent_runs: u32,
) -> Result<Vec<Id>, ApiError> {
    let containers = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        if !state.bots.contains_key(&bot) {
            return Ok(Vec::new());
        }
        open_containers(&state, |id| {
            state
                .bot_container_role(id, bot)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        })
    };
    if containers.is_empty() {
        return Ok(Vec::new());
    }
    let active_lanes = bot_active_main_lanes(store, bot).await?;
    if active_lanes.len() >= max_concurrent_runs as usize {
        return Ok(Vec::new());
    }
    let ready = store
        .reader()
        .tasks_for_groups(&containers, true)
        .await
        .map_err(store_error)?;
    let targets = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let mut seen = HashSet::new();
        let mut targets = Vec::new();
        for task in &ready {
            if active_lanes.contains(&(task.group, Some(task.thread))) {
                continue;
            }
            let candidate = match task.assignee {
                Some(assignee) => assignee == bot,
                None => container_board(&state, task.group)
                    .is_some_and(|board| board.claimants.contains(&bot)),
            };
            if candidate && seen.insert(task.group) {
                targets.push(task.group);
            }
        }
        targets
    };
    let mut queued = Vec::new();
    let mut occupied = active_lanes.len();
    for container in targets {
        let claimed =
            schedule_container(store, state, groups, runs, container, max_concurrent_runs).await?;
        let mine = claimed
            .iter()
            .filter(|&&claimed_bot| claimed_bot == bot)
            .count();
        queued.extend(claimed);
        if mine > 0 {
            occupied += mine;
            if occupied >= max_concurrent_runs as usize {
                break;
            }
        }
    }
    Ok(queued)
}

/// Offers each freed Bot any Ready Tasks across its other open containers.
///
/// Callers MUST drop any held container, admit, or gate locks before calling
/// this so global lock ordering (`groups -> admit -> gate`) is preserved.
pub(crate) async fn schedule_freed_bots(
    context: &crate::commands::Core<'_>,
    bots: &[Id],
) -> Vec<Id> {
    let mut queued = Vec::new();
    for &bot in bots {
        if let Ok(extra) = schedule_for_bot(
            context.store,
            context.state,
            context.locks.groups(),
            context.runs,
            bot,
            context.effective_max_concurrent_runs_per_bot(),
        )
        .await
        {
            queued.extend(extra);
        }
    }
    queued
}

/// Schedules every open container that holds a Ready, unbound Task.
///
/// A restart loses the passes that were due when the Space stopped; this one
/// sweep after start-up reconciliation puts those Tasks back in reach.
pub(crate) async fn schedule_ready_containers(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    groups: &crate::commands::GroupLocks,
    runs: &neha_bot::run::RunQueue,
    max_concurrent_runs: u32,
) -> Result<Vec<Id>, ApiError> {
    let containers = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        open_containers(&state, |_| true)
    };
    if containers.is_empty() {
        return Ok(Vec::new());
    }
    let mut ready = store
        .reader()
        .tasks_for_groups(&containers, true)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|task| task.group)
        .collect::<Vec<_>>();
    ready.sort_unstable();
    ready.dedup();
    let mut queued = Vec::new();
    for container in ready {
        queued.extend(
            schedule_container(store, state, groups, runs, container, max_concurrent_runs).await?,
        );
    }
    Ok(queued)
}

/// The unarchived Groups and standalone Boards `keep` admits.
fn open_containers(state: &State, keep: impl Fn(Id) -> bool) -> Vec<Id> {
    state
        .groups
        .values()
        .filter(|group| !group.archived)
        .map(|group| group.id)
        .chain(
            state
                .boards
                .values()
                .filter(|board| board.standalone && !board.archived)
                .map(|board| board.board),
        )
        .filter(|id| keep(*id))
        .collect()
}

/// The Board whose claimants a container's unassigned Tasks wait for: a
/// standalone Board itself, or a Group's legacy attached Board.
pub(super) fn container_board(state: &State, container: Id) -> Option<&BoardView> {
    match state.container_kind(container)? {
        neha_record::state::ContainerKind::Board => state.boards.get(&container),
        neha_record::state::ContainerKind::Group => state
            .groups
            .get(&container)?
            .board_id
            .and_then(|board| state.boards.get(&board)),
        neha_record::state::ContainerKind::Chat => None,
    }
}

/// Queues one immediate User-origin alignment Run on a newly created Draft
/// Task's Thread without claiming the Task.
///
/// Because the Task stays in `TaskState::Draft` with `active_run = None`,
/// `continuation` leaves the Task in `Draft` when the alignment Run finishes.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn queue_draft_alignment_run(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    runs: &neha_bot::run::RunQueue,
    group: Id,
    root_message: Id,
    bot: Id,
    acting: Id,
    external_taint: bool,
) -> Result<Option<Id>, ApiError> {
    let _admit = runs.admit(bot).await;
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        if !state.is_threaded_container(group)
            || state.container_archived(group)
            || !state.can_act_in_conversation(group, bot, acting)
            || !state.bots.contains_key(&bot)
        {
            return Ok(None);
        }
    }
    let (lane_active, _) = bot_main_load(store, bot, group, Some(root_message)).await?;
    let position = lane_active
        .checked_add(1)
        .and_then(|position| u32::try_from(position).ok())
        .ok_or_else(|| ApiError::internal("too many runs are active"))?;
    let run = Id::new();
    let command = Id::new();
    let mut queued_event = json!({
        "run": run,
        "chat": group,
        "bot": bot,
        "message": root_message,
        "command": command,
        "settles_command": false,
        "allow_silent": false,
        "origin": "user",
    });
    if external_taint {
        queued_event["external_taint"] = json!(true);
    }
    let result = json!({"run": run, "bot": bot, "position": position});
    let appended = append(
        store,
        acting,
        command,
        format!("board.draft.start:{root_message}:{bot}:{run}"),
        vec![EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued_event).acting(acting)],
        Some(result),
        None,
    )
    .await?;
    Ok((!appended.existing).then_some(bot))
}

/// The Boards whose next scheduling pass a test makes fail, keyed by Board id.
#[cfg(feature = "test-support")]
static FAILED_SCHEDULE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<Id>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// Makes the next scheduling pass of one Board fail, so a test can prove a
/// committed command still wakes a ready Task when its retry runs.
#[cfg(feature = "test-support")]
pub(crate) fn fail_board_schedule_for_test(board: Id) {
    FAILED_SCHEDULE
        .lock()
        .expect("board schedule failure lock")
        .insert(board);
}

fn take_schedule_failure(board: Id) -> bool {
    #[cfg(feature = "test-support")]
    {
        FAILED_SCHEDULE
            .lock()
            .expect("board schedule failure lock")
            .remove(&board)
    }
    #[cfg(not(feature = "test-support"))]
    {
        let _ = board;
        false
    }
}

/// Claims ready Tasks while the caller already holds the container lock.
pub(super) async fn schedule_container_locked(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    runs: &neha_bot::run::RunQueue,
    group: Id,
    max_concurrent_runs: u32,
) -> Result<Vec<Id>, ApiError> {
    // An archived Board can still have ready Tasks from before the archive.
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        if !state.is_threaded_container(group) || state.container_archived(group) {
            return Ok(Vec::new());
        }
    }
    let task_status_honest = store
        .task_status_honesty_writable()
        .await
        .map_err(store_error)?;
    let mut queued = Vec::new();
    let ready_tasks = store
        .reader()
        .tasks_for_groups(&[group], true)
        .await
        .map_err(store_error)?;
    let mut candidates = ready_tasks.into_iter().map(Some).collect::<Vec<_>>();
    loop {
        let (index, task_id, task_thread, bots) = {
            let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
            // A Board's own Tasks never borrow an attached Group's Grants.
            let (board, standalone) = match state.container_kind(group) {
                Some(neha_record::state::ContainerKind::Group) => (
                    state.groups[&group]
                        .board_id
                        .and_then(|id| state.boards.get(&id)),
                    false,
                ),
                Some(neha_record::state::ContainerKind::Board) => (state.boards.get(&group), true),
                Some(neha_record::state::ContainerKind::Chat) | None => break,
            };
            if state.container_archived(group) || board.is_some_and(|view| view.archived) {
                break;
            }
            let mut candidate = None;
            for (index, task) in candidates.iter().enumerate() {
                let Some(task) = task else {
                    continue;
                };
                if !state
                    .container_role(group, task.owner)
                    .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                {
                    continue;
                }
                let matches_tags = board.is_some_and(|board| {
                    board.tags.is_empty() || task.tags.iter().any(|tag| board.tags.contains(tag))
                });
                // An assignee was chosen by a User and runs whatever its
                // labels. Only the Board's own candidates follow the tag
                // filter, and a legacy attached Board keeps that filter too.
                let assigned = task.assignee.is_some();
                let mut bots = if let Some(assignee) = task.assignee {
                    vec![assignee]
                } else if let Some(board) = board.filter(|_| matches_tags) {
                    board.claimants.clone()
                } else {
                    Vec::new()
                };
                bots.sort_unstable();
                bots.dedup();
                bots.retain(|bot| {
                    (assigned
                        || !standalone
                        || board.is_some_and(|view| view.claimants.contains(bot)))
                        && state.bots.contains_key(bot)
                        && state
                            .bot_container_role(group, *bot)
                            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
                });
                if !bots.is_empty() {
                    candidate = Some((index, task.task, task.thread, bots));
                    break;
                }
            }
            match candidate {
                Some(candidate) => candidate,
                None => break,
            }
        };
        // A Bot is eligible for this Task when its Thread lane `(group, thread)`
        // is idle and its total active Main lanes are below `max_concurrent_runs`.
        // Spread work across multiple claimants by trying eligible Bots in
        // ascending `(total_lanes, bot)` order; if the top claimant concurrently
        // became busy before `admit`, try the next idle eligible claimant
        // instead of abandoning the Task for this pass.
        let mut ranked: Vec<(usize, Id)> = Vec::new();
        for bot in bots {
            let (lane_active, total_lanes) =
                bot_main_load(store, bot, group, Some(task_thread)).await?;
            if lane_active == 0 && total_lanes < max_concurrent_runs as usize {
                ranked.push((total_lanes, bot));
            }
        }
        ranked.sort_unstable();
        if ranked.is_empty() {
            // Every eligible Bot either holds this Thread's lane or is at its
            // concurrency limit; try the next ready Task and let a later pass
            // claim this one.
            candidates[index] = None;
            continue;
        }
        let mut claimed = false;
        for (_, bot) in ranked {
            let _admit = runs.admit(bot).await;
            let (lane_active, total_lanes) =
                bot_main_load(store, bot, group, Some(task_thread)).await?;
            let current_task = store
                .reader()
                .task_by_id(task_id)
                .await
                .map_err(store_error)?;
            let task_owner = match candidates[index].as_ref() {
                Some(task) => task.owner,
                None => break,
            };
            let (task_gone, bot_ready) = {
                let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
                let task_gone = !current_task
                    .as_ref()
                    .is_some_and(|task| task.state == TaskState::Ready && task.active_run.is_none())
                    // Admission can wait. Recheck the archive bit before committing the Run.
                    || state.container_archived(group);
                let bot_ready = !task_gone
                    && state.can_act_in_conversation(group, bot, task_owner)
                    && state.bots.contains_key(&bot)
                    && lane_active == 0
                    && total_lanes < max_concurrent_runs as usize;
                (task_gone, bot_ready)
            };
            if task_gone {
                break;
            }
            if !bot_ready {
                continue;
            }
            let task = candidates[index]
                .take()
                .ok_or_else(|| ApiError::internal("the Board candidate disappeared"))?;
            let run = Id::new();
            let command = Id::new();
            let position = lane_active
                .checked_add(1)
                .and_then(|position| u32::try_from(position).ok())
                .ok_or_else(|| ApiError::internal("too many runs are active"))?;
            let result = json!({
                "task": task_id,
                "run": run,
                "bot": bot,
                "position": position,
            });
            // A Task created in a Run that read external content passes its taint
            // to the claiming Run, so the Run starts external from enqueue on.
            // A missing `tasks` origin fact cannot prove the Task clean, so it
            // fails closed as tainted.
            let tainted = store
                .reader()
                .task_created_origin(task_id)
                .await
                .map_err(store_error)?
                .is_none_or(|origin| origin.external_taint);
            let mut queued_event = json!({
                "run": run,
                "chat": group,
                "bot": bot,
                "message": task.root_message,
                "command": command,
                "settles_command": false,
                "allow_silent": false,
                "origin": "board_task",
            });
            if tainted {
                queued_event["external_taint"] = json!(true);
            }
            let appended = append(
                store,
                task.owner,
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
                            source: task_status_honest.then_some(TaskTransitionSource::Runtime),
                        })
                        .map_err(json_error)?,
                    )
                    .acting(task.owner),
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued_event)
                        .acting(task.owner),
                ],
                Some(result),
                None,
            )
            .await?;
            if !appended.existing {
                queued.push(bot);
            }
            claimed = true;
            break;
        }
        if !claimed {
            candidates[index] = None;
        }
    }
    Ok(queued)
}
