//! The Board writes a Bot's tool call makes: creating Tasks and settling
//! the Task its Run owns, from inside the Run.

use super::*;

/// Verifies that `group` is a live threaded container and that both `acting`
/// and `bot` currently hold `Post` authority there.
fn require_bot_can_post(
    state: &neha_record::state::State,
    group: Id,
    bot: Id,
    acting: Id,
) -> Result<(), ApiError> {
    if !state.is_threaded_container(group) || state.container_archived(group) {
        return Err(ApiError::not_found("no such Group"));
    }
    if !state
        .container_role(group, acting)
        .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
    {
        return Err(ApiError::forbidden("the User cannot post in the Group"));
    }
    if !state
        .bot_container_role(group, bot)
        .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
    {
        return Err(ApiError::forbidden("the Bot cannot post in the Group"));
    }
    Ok(())
}

/// How a Bot's Task write identifies and formats its result.
enum BotTaskWriteMode<'a> {
    /// `task_create`: a single Task with a fresh command id.
    Single,
    /// `task_plan`: 1..=`MAX_TASK_PLAN_TASKS` Tasks keyed by `(run, call)` for
    /// idempotent replay.
    Plan { call: &'a str },
}

fn plan_item_error(
    mode: &BotTaskWriteMode<'_>,
    index: usize,
    key: Option<&str>,
    field: &str,
    reason: impl std::fmt::Display,
) -> ApiError {
    match mode {
        BotTaskWriteMode::Single => ApiError::invalid_argument(reason.to_string()),
        BotTaskWriteMode::Plan { .. } => {
            let label = match key.map(str::trim).filter(|key| !key.is_empty()) {
                Some(key) => format!("tasks[{index}] ({key})"),
                None => format!("tasks[{index}]"),
            };
            ApiError::invalid_argument(format!("{label}: {field}: {reason}"))
        }
    }
}

/// Validates and writes one or more Tasks from a Bot Run in a single append,
/// then schedules the container once.
///
/// Both `task_create` and `task_plan` go through this path so assignee,
/// dependency, cycle, and provenance rules live in one place.
async fn write_bot_tasks(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    mode: BotTaskWriteMode<'_>,
    tasks: Vec<neha_loop::tools::PlannedTask>,
    start_run: bool,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    let BoardWrite {
        store,
        state,
        groups,
        runs,
        plane,
    } = write;
    let BoardRun { bot, run, acting } = run;
    if matches!(mode, BotTaskWriteMode::Single) && start_run {
        if tasks
            .first()
            .is_none_or(|item| item.state != Some(TaskState::Draft))
        {
            return Err(ApiError::invalid_argument(
                "start_run is only valid when state is \"draft\"",
            ));
        }
        if tasks.first().is_none_or(|item| item.assignee.is_none()) {
            return Err(ApiError::invalid_argument("start_run requires an assignee"));
        }
    }
    if tasks
        .iter()
        .any(|item| item.title.is_some() || item.state == Some(TaskState::Draft))
    {
        tasks::require_unified_group_task_writable(store).await?;
    }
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
    let (command, fingerprint) = match mode {
        BotTaskWriteMode::Single => {
            let command = Id::new();
            (command, format!("board.tool.create:{command}"))
        }
        BotTaskWriteMode::Plan { call } => {
            let command = Id::from_deterministic(
                0,
                &[
                    b"board.tool.plan",
                    run.as_uuid().as_bytes(),
                    call.as_bytes(),
                ],
            );
            let serialized = serde_json::to_string(&tasks).map_err(json_error)?;
            let fingerprint = format!("board.tool.plan:{group}:{acting}:{serialized}");
            if let Some(record) = store.command(command).await.map_err(store_error)? {
                if record.fingerprint != fingerprint {
                    return Err(ApiError::idempotency_conflict(format!(
                        "command {command} was reused with different parameters"
                    )));
                }
                drop(gate);
                let queued = schedule_container(
                    store,
                    state,
                    groups,
                    runs,
                    group,
                    plane.automation.limits.max_concurrent_runs_per_bot,
                )
                .await?;
                return Ok((record.result.unwrap_or_else(|| json!({})), queued));
            }
            (command, fingerprint)
        }
    };

    if matches!(mode, BotTaskWriteMode::Plan { .. }) {
        if tasks.is_empty() {
            return Err(ApiError::invalid_argument(
                "task_plan requires at least 1 Task",
            ));
        }
        if tasks.len() > neha_loop::tools::MAX_TASK_PLAN_TASKS {
            return Err(ApiError::invalid_argument(format!(
                "task_plan accepts at most {} Tasks",
                neha_loop::tools::MAX_TASK_PLAN_TASKS
            )));
        }
    }

    let mut assigned_ids: Vec<(Id, Id)> = Vec::with_capacity(tasks.len());
    let mut key_to_id: HashMap<&str, Id> = HashMap::new();
    for (index, item) in tasks.iter().enumerate() {
        let task_id = Id::new();
        let message_id = Id::new();
        assigned_ids.push((task_id, message_id));
        if item.text.trim().is_empty() {
            return Err(plan_item_error(
                &mode,
                index,
                item.key.as_deref(),
                "text",
                "text must not be empty",
            ));
        }
        if let Some(raw_key) = item.key.as_deref() {
            let key = raw_key.trim();
            if key.is_empty() {
                return Err(plan_item_error(
                    &mode,
                    index,
                    Some(raw_key),
                    "key",
                    "key must not be empty",
                ));
            }
            if key_to_id.insert(key, task_id).is_some() {
                return Err(plan_item_error(
                    &mode,
                    index,
                    Some(key),
                    "key",
                    format!("duplicate key {key:?}"),
                ));
            }
        }
    }

    let mut external_need_ids: Vec<Id> = Vec::new();
    for (index, item) in tasks.iter().enumerate() {
        for raw_need in &item.needs {
            let need = raw_need.trim();
            if key_to_id.contains_key(need) {
                continue;
            }
            let id = need.parse::<Id>().map_err(|_| {
                plan_item_error(
                    &mode,
                    index,
                    item.key.as_deref(),
                    "needs",
                    format!("{raw_need:?} is not a key in this plan or a Task in the Group"),
                )
            })?;
            external_need_ids.push(id);
        }
    }
    external_need_ids.sort_unstable();
    external_need_ids.dedup();
    let existing_need_views = store
        .reader()
        .tasks_by_ids(&external_need_ids)
        .await
        .map_err(store_error)?;

    let (run_message, run_chat, external_taint) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .runs
            .get(&run)
            .ok_or_else(|| ApiError::conflict("the Run already ended"))?;
        (
            view.message,
            view.chat,
            neha_record::state::taint::run_external_tainted_hot(&state, run),
        )
    };
    let origin_message = match store
        .reader()
        .message_by_id(run_message)
        .await
        .map_err(store_error)?
    {
        Some(message) if message.chat == run_chat && message.author == Author::User(acting) => {
            Some(run_message)
        }
        _ => None,
    };

    struct PreparedTask {
        key: Option<String>,
        title: Option<String>,
        task: Id,
        message: Id,
        text: String,
        tags: Vec<String>,
        needs: Vec<Id>,
        assignee: Option<Id>,
        initial: TaskState,
    }

    let prepared = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        // A Bot-created Task stays in its Run's threaded container.
        require_bot_can_post(&state, group, bot, acting)?;

        let mut prepared = Vec::with_capacity(tasks.len());
        for (index, item) in tasks.iter().enumerate() {
            let (task_id, message_id) = assigned_ids[index];

            let mut resolved_needs = Vec::with_capacity(item.needs.len());
            let mut seen_needs = HashSet::with_capacity(item.needs.len());
            for need in &item.needs {
                let need = need.trim();
                let need_id = if let Some(&planned_id) = key_to_id.get(need) {
                    if planned_id == task_id {
                        return Err(plan_item_error(
                            &mode,
                            index,
                            item.key.as_deref(),
                            "needs",
                            "a Task cannot need itself",
                        ));
                    }
                    planned_id
                } else {
                    let existing_id = need.parse::<Id>().expect("validated above");
                    let view = existing_need_views
                        .get(&existing_id)
                        .filter(|task| task.group == group)
                        .ok_or_else(|| {
                            plan_item_error(
                                &mode,
                                index,
                                item.key.as_deref(),
                                "needs",
                                "a need is a Task in the Group",
                            )
                        })?;
                    if view.state == TaskState::Canceled {
                        return Err(plan_item_error(
                            &mode,
                            index,
                            item.key.as_deref(),
                            "needs",
                            "a canceled Task cannot be a need",
                        ));
                    }
                    existing_id
                };
                if seen_needs.insert(need_id) {
                    resolved_needs.push(need_id);
                }
            }

            // A plan-internal dependency is brand new and therefore not yet
            // Completed; only existing Completed Tasks satisfy a need at
            // creation time.
            let initial = if item.state == Some(TaskState::Draft) {
                TaskState::Draft
            } else if resolved_needs.iter().all(|need| {
                existing_need_views
                    .get(need)
                    .is_some_and(|task| task.state == TaskState::Completed)
            }) {
                TaskState::Ready
            } else {
                TaskState::Waiting
            };

            validate_task_assignee_reason(
                &state,
                group,
                acting,
                item.assignee,
                initial,
                TaskWriter::Bot,
            )
            .map_err(|reason| {
                plan_item_error(&mode, index, item.key.as_deref(), "assignee", reason)
            })?;

            let title = tasks::normalize_optional_title(item.title.clone()).map_err(|err| {
                plan_item_error(&mode, index, item.key.as_deref(), "title", err.to_string())
            })?;

            prepared.push(PreparedTask {
                key: item.key.as_deref().map(|key| key.trim().to_owned()),
                title,
                task: task_id,
                message: message_id,
                text: item.text.clone(),
                tags: item.tags.clone(),
                needs: resolved_needs,
                assignee: item.assignee,
                initial,
            });
        }
        prepared
    };

    if matches!(mode, BotTaskWriteMode::Plan { .. }) {
        // Existing Tasks cannot depend on newly-created Tasks, so any cycle
        // sits strictly within the planned graph.
        let planned_map: HashMap<Id, TaskView> = prepared
            .iter()
            .map(|item| {
                (
                    item.task,
                    TaskView {
                        task: item.task,
                        group,
                        root_message: item.message,
                        origin_message,
                        external_taint: external_taint.then_some(true),
                        thread: item.message,
                        title: item.title.clone(),
                        owner: acting,
                        assignee: item.assignee,
                        tags: Vec::new(),
                        needs: item.needs.clone(),
                        state: item.initial,
                        active_run: None,
                        claimed_by: None,
                        created: neha::time::Timestamp::UNIX_EPOCH,
                        changed_seq: neha::seq::Seq::ZERO,
                    },
                )
            })
            .collect();
        for (index, item) in prepared.iter().enumerate() {
            if neha_record::state::board::forms_cycle_in_map(&planned_map, item.task, &item.needs) {
                return Err(plan_item_error(
                    &mode,
                    index,
                    item.key.as_deref(),
                    "needs",
                    "a Task's dependencies cannot form a cycle",
                ));
            }
        }
    }

    let mut drafts = Vec::with_capacity(prepared.len() * 2);
    let mut plan_results = Vec::with_capacity(prepared.len());
    for item in &prepared {
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": item.message,
                    "chat": group,
                    "text": item.text,
                    "mentions": [],
                    "all_bots": false,
                }),
            )
            .acting(acting),
        );
        drafts.push(tasks::task_created_event_draft(
            Author::Bot(bot),
            Some(acting),
            TaskCreated {
                task: item.task,
                group,
                root_message: item.message,
                title: item.title.clone(),
                owner: acting,
                assignee: item.assignee,
                tags: item.tags.clone(),
                needs: item.needs.clone(),
                state: item.initial,
                source_group: None,
                source_message: None,
                origin_message,
                external_taint: external_taint.then_some(true),
            },
        )?);
        let mut entry = json!({
            "task": item.task,
            "message": item.message,
            "state": item.initial,
        });
        if let Some(title) = &item.title {
            entry["title"] = json!(title);
        }
        if let Some(key) = &item.key {
            entry["key"] = json!(key);
        }
        plan_results.push(entry);
    }

    let result = match mode {
        BotTaskWriteMode::Single => {
            let item = &prepared[0];
            let mut single = json!({
                "task": item.task,
                "message": item.message,
                "state": item.initial,
            });
            if let Some(title) = &item.title {
                single["title"] = json!(title);
            }
            single
        }
        BotTaskWriteMode::Plan { .. } => json!({"tasks": plan_results}),
    };

    let appended = append(
        store,
        acting,
        command,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        let stored = store
            .command(command)
            .await
            .map_err(store_error)?
            .and_then(|record| record.result)
            .unwrap_or(result);
        drop(gate);
        let queued = schedule_container(
            store,
            state,
            groups,
            runs,
            group,
            plane.automation.limits.max_concurrent_runs_per_bot,
        )
        .await?;
        return Ok((stored, queued));
    }
    drop(gate);
    let mut queued = Vec::new();
    if matches!(mode, BotTaskWriteMode::Single)
        && prepared[0].initial == TaskState::Draft
        && start_run
    {
        if let Some(assignee) = prepared[0].assignee
            && let Some(queued_bot) = queue_draft_alignment_run(
                store,
                state,
                runs,
                group,
                prepared[0].message,
                assignee,
                acting,
                external_taint,
            )
            .await?
        {
            queued.push(queued_bot);
        }
    } else if prepared.iter().any(|item| item.initial != TaskState::Draft) {
        queued = schedule_container(
            store,
            state,
            groups,
            runs,
            group,
            plane.automation.limits.max_concurrent_runs_per_bot,
        )
        .await?;
    }
    Ok((result, queued))
}

/// Creates a Task from inside a Bot Run.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    title: Option<String>,
    text: String,
    initial_state: Option<TaskState>,
    start_run: bool,
    tags: Vec<String>,
    needs: Vec<Id>,
    assignee: Option<Id>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    write_bot_tasks(
        write,
        run,
        group,
        BotTaskWriteMode::Single,
        vec![neha_loop::tools::PlannedTask {
            key: None,
            title,
            text,
            state: initial_state,
            tags,
            needs: needs.into_iter().map(|id| id.to_string()).collect(),
            assignee,
        }],
        start_run,
    )
    .await
}

/// Whether `bot` is eligible to claim a `Ready` Task in `group` on a fresh
/// autonomous Run once its current Run in the same Thread finishes (holding the
/// Thread lane prevents immediate in-call claiming).
fn will_bot_claim_after_turn(
    state: &neha_record::state::State,
    group: Id,
    bot: Id,
    task_owner: Id,
    assignee: Option<Id>,
    tags: &[String],
) -> bool {
    if !state.bots.contains_key(&bot)
        || !state
            .bot_container_role(group, bot)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        || !state.can_act_in_conversation(group, bot, task_owner)
    {
        return false;
    }
    let board = super::schedule::container_board(state, group);
    if board.is_some_and(|board| board.archived) {
        return false;
    }
    if let Some(target) = assignee {
        return target == bot;
    }
    board.is_some_and(|board| {
        board.claimants.contains(&bot)
            && (board.tags.is_empty() || tags.iter().any(|tag| board.tags.contains(tag)))
    })
}

const SELF_CLAIM_HANDOFF_NOTE: &str = "This Task is ready and will be claimed automatically by a \
    fresh autonomous Run as soon as this turn ends. Post a brief confirmation and end your turn \
    now instead of executing the full deliverable in this turn.";

const OTHER_BOT_CLAIMED_HANDOFF_NOTE: &str = "Another Bot has already claimed this Task. Post a \
    brief confirmation and end your turn.";

/// Populates the post-schedule handoff hint when the calling Bot moved the
/// current Thread's Task to `ready`.
async fn annotate_ready_handoff(
    store: &neha_record_sql::store::ProjectedStore,
    result: &mut serde_json::Value,
    task_id: Id,
    bot: Id,
    assignee: Option<Id>,
    claim_after_turn: bool,
) {
    if !claim_after_turn {
        return;
    }
    if assignee.is_none()
        && let Ok(Some(current)) = store.reader().task_by_id(task_id).await
        && current.state == TaskState::Claimed
        && current.claimed_by != Some(bot)
    {
        result["handoff_note"] = json!(OTHER_BOT_CLAIMED_HANDOFF_NOTE);
        return;
    }
    result["will_claim_after_turn"] = json!(true);
    result["handoff_note"] = json!(SELF_CLAIM_HANDOFF_NOTE);
}

/// Attaches a Task in place to the current Group Thread from inside a Bot Run.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn attach_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    title: Option<String>,
    initial_state: Option<TaskState>,
    tags: Vec<String>,
    needs: Vec<Id>,
    assignee: Option<Id>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    let BoardWrite {
        store,
        state,
        groups,
        runs,
        plane,
    } = write;
    let BoardRun { bot, run, acting } = run;
    let title = tasks::normalize_optional_title(title)?;
    let initial_state = tasks::check_backlog_state(initial_state)?.unwrap_or(TaskState::Draft);
    if title.is_some() || initial_state == TaskState::Draft {
        tasks::require_unified_group_task_writable(store).await?;
    }
    let _group_lock = groups.lock_many(&[group]).await;
    let gate = runs.gate(bot).await;
    let (thread_root, run_message, run_chat, external_taint) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .runs
            .get(&run)
            .filter(|run| run.status.is_active())
            .ok_or_else(|| ApiError::conflict("the Run already ended"))?;
        require_bot_can_post(&state, group, bot, acting)?;
        let thread_root = view.thread_id.ok_or_else(|| {
            ApiError::invalid_argument(
                "task_attach can only be called inside a Group or Board Thread",
            )
        })?;
        (
            thread_root,
            view.message,
            view.chat,
            neha_record::state::taint::run_external_tainted_hot(&state, run),
        )
    };
    let projected_tasks = store
        .reader()
        .tasks_for_groups(&[group], false)
        .await
        .map_err(store_error)?;
    if let Some(existing) = projected_tasks
        .iter()
        .find(|task| task.root_message == thread_root)
    {
        drop(gate);
        drop(_group_lock);
        return Ok((
            json!({
                "task": existing.task,
                "message": existing.root_message,
                "state": existing.state,
                "title": existing.title,
                "existing": true,
            }),
            Vec::new(),
        ));
    }
    let root_msg = store
        .reader()
        .message_by_id(thread_root)
        .await
        .map_err(store_error)?
        .filter(|message| message.chat == group)
        .ok_or_else(|| ApiError::not_found("no such Thread root Message"))?;
    let origin_message = if root_msg.author == Author::User(acting) {
        Some(thread_root)
    } else {
        store
            .reader()
            .message_by_id(run_message)
            .await
            .map_err(store_error)?
            .filter(|message| message.chat == run_chat && message.author == Author::User(acting))
            .map(|_| run_message)
    };
    let (effective_assignee, effective_state, claim_after_turn) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        require_bot_can_post(&state, group, bot, acting)?;
        let effective_state = if initial_state == TaskState::Draft {
            TaskState::Draft
        } else if needs.iter().all(|need| {
            projected_tasks
                .iter()
                .find(|task| task.task == *need)
                .is_some_and(|task| task.state == TaskState::Completed)
        }) {
            TaskState::Ready
        } else {
            TaskState::Waiting
        };
        let default_assignee = if assignee.is_none()
            && state
                .groups
                .get(&group)
                .is_some_and(|group| group.board_id.is_none())
        {
            Some(bot)
        } else {
            assignee
        };
        validate_task_assignee_reason(
            &state,
            group,
            acting,
            default_assignee,
            effective_state,
            TaskWriter::Bot,
        )
        .map_err(ApiError::invalid_argument)?;
        for need in &needs {
            let need_view = projected_tasks
                .iter()
                .find(|task| task.task == *need && task.group == group)
                .ok_or_else(|| ApiError::invalid_argument("a need is a Task in the Group"))?;
            if need_view.state == TaskState::Canceled {
                return Err(ApiError::invalid_argument(
                    "a canceled Task cannot be a need",
                ));
            }
        }
        let claim_after_turn = effective_state == TaskState::Ready
            && will_bot_claim_after_turn(&state, group, bot, acting, default_assignee, &tags);
        (default_assignee, effective_state, claim_after_turn)
    };
    let task_id = Id::new();
    let command = Id::new();
    let mut result = json!({
        "task": task_id,
        "message": thread_root,
        "state": effective_state,
    });
    if let Some(title) = &title {
        result["title"] = json!(title);
    }
    let draft = tasks::task_created_event_draft(
        Author::Bot(bot),
        Some(acting),
        TaskCreated {
            task: task_id,
            group,
            root_message: thread_root,
            title,
            owner: acting,
            assignee: effective_assignee,
            tags,
            needs,
            state: effective_state,
            source_group: None,
            source_message: None,
            origin_message,
            external_taint: external_taint.then_some(true),
        },
    )?;
    let _ = append(
        store,
        acting,
        command,
        format!("board.tool.attach:{command}"),
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    drop(gate);
    drop(_group_lock);
    let queued = if effective_state != TaskState::Draft {
        schedule_container(
            store,
            state,
            groups,
            runs,
            group,
            plane.automation.limits.max_concurrent_runs_per_bot,
        )
        .await?
    } else {
        Vec::new()
    };
    annotate_ready_handoff(
        store,
        &mut result,
        task_id,
        bot,
        effective_assignee,
        claim_after_turn,
    )
    .await;
    Ok((result, queued))
}

/// Moves a Task in the current Group or Board between `draft` and `ready`
/// (optionally updating its readable title or Bot assignee) from inside a Bot
/// Run.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn set_state_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    task_id: Id,
    target: TaskState,
    title: Option<String>,
    assignee: Option<Id>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    let BoardWrite {
        store,
        state,
        groups,
        runs,
        plane,
    } = write;
    let BoardRun { bot, run, acting } = run;
    tasks::check_backlog_state(Some(target))?;
    let title = tasks::normalize_optional_title(title)?;
    if target == TaskState::Draft || title.is_some() {
        tasks::require_unified_group_task_writable(store).await?;
    }
    let _group_lock = groups.lock_many(&[group]).await;
    let gate = runs.gate(bot).await;
    let (run_chat, run_thread) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let run_view = state
            .runs
            .get(&run)
            .filter(|run| run.status.is_active())
            .ok_or_else(|| ApiError::conflict("the Run already ended"))?;
        require_bot_can_post(&state, group, bot, acting)?;
        (run_view.chat, run_view.thread_id)
    };
    let view = load_task(store, task_id).await?;
    if view.group != group {
        return Err(ApiError::not_found("no such Task in this Group or Board"));
    }
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let allowed = view.owner == acting
            || state
                .container_role(group, acting)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Manage));
        if !allowed {
            return Err(ApiError::forbidden(
                "only the Task owner or a Group manager changes its state",
            ));
        }
    }
    if view.state == TaskState::Canceled {
        return Err(ApiError::invalid_argument(
            "a canceled Task cannot change state",
        ));
    }
    if view.active_run.is_some() && view.active_run != Some(run) {
        return Err(ApiError::conflict("another active Run owns this Task"));
    }
    let (effective_assignee, next_assignee) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let plain_group = state
            .groups
            .get(&view.group)
            .is_some_and(|group| group.board_id.is_none());
        let effective_assignee = match assignee {
            Some(id) => Some(id),
            None if target == TaskState::Ready && view.assignee.is_none() && plain_group => {
                Some(bot)
            }
            None => view.assignee,
        };
        if target == TaskState::Draft && assignee.is_some() {
            validate_task_assignee_reason(
                &state,
                view.group,
                acting,
                effective_assignee,
                TaskState::Draft,
                TaskWriter::Bot,
            )
            .map_err(ApiError::invalid_argument)?;
        }
        let next_assignee = (effective_assignee != view.assignee)
            .then_some(effective_assignee)
            .flatten();
        (effective_assignee, next_assignee)
    };
    let effective = if target == TaskState::Draft {
        TaskState::Draft
    } else {
        if matches!(view.state, TaskState::Claimed | TaskState::Blocked) {
            return Err(ApiError::invalid_argument(
                "use task_release to return an active claimed Task to ready",
            ));
        }
        {
            let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
            tasks::validate_task_ready_claimable(
                &state,
                view.group,
                acting,
                effective_assignee,
                TaskWriter::Bot,
            )
            .map_err(ApiError::invalid_argument)?;
        }
        let need_views = store
            .reader()
            .tasks_by_ids(&view.needs)
            .await
            .map_err(store_error)?;
        if view.needs.iter().all(|need| {
            need_views
                .get(need)
                .is_some_and(|need| need.state == TaskState::Completed)
        }) {
            TaskState::Ready
        } else {
            TaskState::Waiting
        }
    };
    let mut drafts = Vec::new();
    if title.is_some() || next_assignee.is_some() {
        drafts.push(tasks::task_updated_event_draft(
            Author::Bot(bot),
            Some(acting),
            TaskUpdated {
                task: task_id,
                title: title.clone(),
                clear_title: None,
                clear_assignee: None,
                assignee: next_assignee,
                tags: None,
                needs: None,
            },
        )?);
    }
    drafts.push(tasks::task_state_changed_event_draft(
        Author::Bot(bot),
        Some(acting),
        TaskStateChanged {
            task: task_id,
            state: effective,
            run: None,
            bot: None,
            by: acting,
            reason: None,
        },
    )?);
    let owns_claim = view.active_run == Some(run) && view.claimed_by == Some(bot);
    if owns_claim && effective == TaskState::Draft {
        let chain = resolve_claim(store, state, &view).await?;
        let caller = std::collections::HashSet::from([run]);
        let cascade_ids: Vec<Id> = {
            let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
            chain
                .ending_runs(&state)
                .into_iter()
                .filter(|id| !caller.contains(id))
                .collect()
        };
        let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
            &store.reader(),
            state,
            &cascade_ids,
        )
        .await
        .map_err(store_error)?;
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        drafts.extend(claim_cascade_drafts_except(
            &state,
            &chain,
            &caller,
            &pending_approvals,
        ));
    }
    let claim_after_turn = if effective == TaskState::Ready
        && run_chat == view.group
        && run_thread == Some(view.thread)
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        will_bot_claim_after_turn(
            &state,
            view.group,
            bot,
            view.owner,
            effective_assignee,
            &view.tags,
        )
    } else {
        false
    };
    let mut result = json!({"task": task_id, "state": effective});
    if let Some(title) = title {
        result["title"] = json!(title);
    }
    if let Some(assignee) = next_assignee {
        result["assignee"] = json!(assignee);
    }
    let command = Id::new();
    let appended = append(
        store,
        acting,
        command,
        format!("board.tool.set_state:{command}"),
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if !appended.existing && owns_claim && effective == TaskState::Draft {
        crate::commands::cleanup::release_ended_executions(
            &plane.runs,
            &plane.screens,
            &appended.events,
        );
        if let Some(worker) = &plane.worker_runtime {
            worker.clear_deferred_wakes_for_thread(view.group, view.thread);
        }
    }
    drop(gate);
    drop(_group_lock);
    let queued = if effective == TaskState::Ready {
        schedule_container(
            store,
            state,
            groups,
            runs,
            group,
            plane.automation.limits.max_concurrent_runs_per_bot,
        )
        .await?
    } else {
        Vec::new()
    };
    annotate_ready_handoff(
        store,
        &mut result,
        task_id,
        bot,
        effective_assignee,
        claim_after_turn,
    )
    .await;
    Ok((result, queued))
}

/// Creates a Bot's plan of dependent Tasks in one write.
pub(crate) async fn plan_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    call: &str,
    tasks: Vec<neha_loop::tools::PlannedTask>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    write_bot_tasks(
        write,
        run,
        group,
        BotTaskWriteMode::Plan { call },
        tasks,
        false,
    )
    .await
}

/// Returns the Tasks a Group Bot may read.
pub(crate) async fn list_from_bot(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    group: Id,
    acting: Id,
) -> Result<serde_json::Value, ApiError> {
    Ok(json!(tasks_for_group(store, state, group, acting).await?))
}

/// Settles the Task one Bot Run owns.
///
/// A released Task is Ready again while the releasing Run keeps working, so
/// the container is scheduled once the write lands: an idle claimant takes it
/// at once. Returns the result and the Bots whose pumps the pass queued.
pub(crate) async fn settle_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    task_id: Id,
    target: TaskState,
    reason: Option<String>,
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
    let view = load_task(store, task_id).await?;
    if view.active_run != Some(run) || view.claimed_by != Some(bot) {
        return Err(ApiError::forbidden("this Run does not own the Task"));
    }
    if view.owner != acting {
        return Err(ApiError::forbidden("the Task belongs to another User"));
    }
    let owner = view.owner;
    let result = json!({"task": task_id, "state": target});
    let command = Id::new();
    // The Run settles its Task explicitly, so the child lanes it spawned must
    // end in the same transaction: a released or failed Task leaves none
    // working that could deliver into it.
    let mut drafts = vec![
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
    ];
    {
        let view = load_task(store, task_id).await?;
        // The Run gives up a claim whose participants all end with it: the
        // record has to name them, or the Task keeps its claim until a retry
        // can.
        let chain = resolve_claim(store, state, &view).await?;
        // The Run that released or failed the Task keeps its own turn: it
        // loses the binding but is not one of the lanes the settlement ends.
        let caller = std::collections::HashSet::from([run]);
        let cascade_ids: Vec<Id> = {
            let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
            chain
                .ending_runs(&state)
                .into_iter()
                .filter(|id| !caller.contains(id))
                .collect()
        };
        let pending_approvals = neha_bot::run::drafts::load_pending_approvals_for_runs(
            &store.reader(),
            state,
            &cascade_ids,
        )
        .await
        .map_err(store_error)?;
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        drafts.extend(claim_cascade_drafts_except(
            &state,
            &chain,
            &caller,
            &pending_approvals,
        ));
    }
    let appended = append(
        store,
        acting,
        command,
        format!("board.tool.settle:{command}"),
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if !appended.existing {
        crate::commands::cleanup::release_ended_executions(
            &plane.runs,
            &plane.screens,
            &appended.events,
        );
    }
    drop(gate);
    let queued = if target == TaskState::Ready {
        schedule_container(
            store,
            state,
            groups,
            runs,
            view.group,
            plane.automation.limits.max_concurrent_runs_per_bot,
        )
        .await?
    } else {
        Vec::new()
    };
    Ok((result, queued))
}
