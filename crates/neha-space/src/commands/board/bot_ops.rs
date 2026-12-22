//! The Board writes a Bot's tool call makes: creating Tasks and settling
//! the Task its Run owns, from inside the Run.

use super::*;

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
                    plane.standing.limits.max_concurrent_runs_per_bot,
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
        if !state.is_threaded_container(group) || state.container_archived(group) {
            return Err(ApiError::not_found("no such Group"));
        }
        if !state
            .container_role(group, acting)
            .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
        {
            return Err(ApiError::forbidden("the User cannot post in the Group"));
        }

        let mut prepared = Vec::with_capacity(tasks.len());
        for (index, item) in tasks.iter().enumerate() {
            let (task_id, message_id) = assigned_ids[index];
            validate_task_assignee_reason(&state, group, acting, item.assignee, TaskWriter::Bot)
                .map_err(|reason| {
                    plan_item_error(&mode, index, item.key.as_deref(), "assignee", reason)
                })?;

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
            let initial = if resolved_needs.iter().all(|need| {
                existing_need_views
                    .get(need)
                    .is_some_and(|task| task.state == TaskState::Completed)
            }) {
                TaskState::Ready
            } else {
                TaskState::Waiting
            };

            prepared.push(PreparedTask {
                key: item.key.as_deref().map(|key| key.trim().to_owned()),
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
        drafts.push(
            EventDraft::new(
                EventKind::TaskCreated,
                Author::Bot(bot),
                serde_json::to_value(TaskCreated {
                    task: item.task,
                    group,
                    root_message: item.message,
                    owner: acting,
                    assignee: item.assignee,
                    tags: item.tags.clone(),
                    needs: item.needs.clone(),
                    state: item.initial,
                    source_group: None,
                    source_message: None,
                    origin_message,
                    external_taint: external_taint.then_some(true),
                })
                .map_err(json_error)?,
            )
            .acting(acting),
        );
        let mut entry = json!({
            "task": item.task,
            "message": item.message,
            "state": item.initial,
        });
        if let Some(key) = &item.key {
            entry["key"] = json!(key);
        }
        plan_results.push(entry);
    }

    let result = match mode {
        BotTaskWriteMode::Single => {
            let item = &prepared[0];
            json!({"task": item.task, "message": item.message})
        }
        BotTaskWriteMode::Plan { .. } => json!({"tasks": plan_results}),
    };

    let appended = append(
        store,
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
            plane.standing.limits.max_concurrent_runs_per_bot,
        )
        .await?;
        return Ok((stored, queued));
    }
    drop(gate);
    let queued = schedule_container(
        store,
        state,
        groups,
        runs,
        group,
        plane.standing.limits.max_concurrent_runs_per_bot,
    )
    .await?;
    Ok((result, queued))
}

/// Creates a Task from inside a Bot Run.
pub(crate) async fn create_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    text: String,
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
            text,
            tags,
            needs: needs.into_iter().map(|id| id.to_string()).collect(),
            assignee,
        }],
    )
    .await
}

/// Creates a Bot's plan of dependent Tasks in one write.
pub(crate) async fn plan_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    call: &str,
    tasks: Vec<neha_loop::tools::PlannedTask>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    write_bot_tasks(write, run, group, BotTaskWriteMode::Plan { call }, tasks).await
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
    let context = plane.context(Id::new());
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
        command,
        format!("board.tool.settle:{command}"),
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if !appended.existing {
        crate::commands::runs::release_ended_executions(&context, &appended.events);
    }
    drop(gate);
    let queued = if target == TaskState::Ready {
        schedule_container(
            store,
            state,
            groups,
            runs,
            view.group,
            plane.standing.limits.max_concurrent_runs_per_bot,
        )
        .await?
    } else {
        Vec::new()
    };
    Ok((result, queued))
}
