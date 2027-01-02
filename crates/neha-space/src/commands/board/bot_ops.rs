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
        && !state.manages_space(bot, acting)
    {
        return Err(ApiError::forbidden("the Bot cannot post in the Group"));
    }
    Ok(())
}

/// Checks the one-time approval a cross-container Task write needs.
///
/// Returns whether an allowed card matches this call. A shared target always
/// needs a matching allowed card; a tainted solo target needs a matching card
/// when one exists, while an Auto review Allow leaves no card. A missing
/// shared card fails closed.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn task_write_approval(
    store: &neha_record_sql::store::ProjectedStore,
    run: Id,
    action: Id,
    tool: &str,
    expected: &neha_loop::tools::TaskCall,
    cross_container: bool,
    is_shared: bool,
    external_taint: bool,
) -> Result<bool, ApiError> {
    if !cross_container {
        return Ok(false);
    }
    let approval = store
        .reader()
        .approval_for_action(run, action)
        .await
        .map_err(store_error)?;
    let matching = approval.as_ref().is_some_and(|view| {
        view.decided == Some(true)
            && view.tool == tool
            && neha_loop::tools::parse(tool, &view.arguments.to_string())
                == Ok(neha_loop::tools::Call::Space(
                    neha_loop::tools::SpaceCall::Task(expected.clone()),
                ))
    });
    if is_shared && !matching {
        return Err(ApiError::forbidden(
            neha_record::state::CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED,
        ));
    }
    if external_taint && approval.is_some() && !matching {
        return Err(ApiError::forbidden(
            neha_record::state::CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED,
        ));
    }
    Ok(matching)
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
#[allow(clippy::too_many_arguments)]
async fn write_bot_tasks(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    mode: BotTaskWriteMode<'_>,
    plan_title: Option<String>,
    _action: Id,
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
                    plane.effective_max_concurrent_runs_per_bot(),
                )
                .await?;
                let mut stored = record.result.unwrap_or_else(|| json!({}));
                if let Some(entries) = plan_entries_from_result(&stored) {
                    let first_text = store
                        .reader()
                        .message_by_id(entries[0].1)
                        .await
                        .ok()
                        .flatten()
                        .map(|message| message.text)
                        .unwrap_or_default();
                    maybe_publish_plan_card(
                        store,
                        state,
                        run,
                        group,
                        bot,
                        acting,
                        command,
                        plan_title.as_deref(),
                        &entries,
                        &first_text,
                        &mut stored,
                    )
                    .await?;
                }
                return Ok((stored, queued));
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
                        state_reason: None,
                        state_history: None,
                        archived_at: None,
                        state_changed_at: None,
                        work_plan_summary: None,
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
        let mut stored = store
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
            plane.effective_max_concurrent_runs_per_bot(),
        )
        .await?;
        if let Some(entries) = plan_entries_from_result(&stored) {
            let first_text = store
                .reader()
                .message_by_id(entries[0].1)
                .await
                .ok()
                .flatten()
                .map(|message| message.text)
                .unwrap_or_default();
            maybe_publish_plan_card(
                store,
                state,
                run,
                group,
                bot,
                acting,
                command,
                plan_title.as_deref(),
                &entries,
                &first_text,
                &mut stored,
            )
            .await?;
        }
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
            plane.effective_max_concurrent_runs_per_bot(),
        )
        .await?;
    }
    if matches!(mode, BotTaskWriteMode::Plan { .. }) {
        let entries: Vec<(Id, Id, TaskState)> = prepared
            .iter()
            .map(|item| (item.task, item.message, item.initial))
            .collect();
        let mut result = result;
        maybe_publish_plan_card(
            store,
            state,
            run,
            group,
            bot,
            acting,
            command,
            plan_title.as_deref(),
            &entries,
            &prepared[0].text,
            &mut result,
        )
        .await?;
        return Ok((result, queued));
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
        None,
        Id::new(),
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
    action: Id,
    explicit_thread: Option<Id>,
    source_chat: Option<Id>,
    approved_for_shared: bool,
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
    let requested_state = initial_state;
    let initial_state = tasks::check_attach_state(initial_state)?.unwrap_or(TaskState::InProgress);
    let _group_lock = groups.lock_many(&[group]).await;
    let gate = runs.gate(bot).await;
    let (thread_root, run_message, run_chat, external_taint, cross_container, is_shared) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .runs
            .get(&run)
            .filter(|run| run.status.is_active())
            .ok_or_else(|| ApiError::conflict("the Run already ended"))?;
        let writable =
            neha_record::state::resolve_writable_target_container(&state, view, Some(group))
                .map_err(ApiError::forbidden)?;
        if writable.cross_container && writable.is_shared && !approved_for_shared {
            return Err(ApiError::forbidden(
                neha_record::state::CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED,
            ));
        }
        require_bot_can_post(&state, group, bot, acting)?;
        let thread_root = if writable.cross_container {
            explicit_thread.ok_or_else(|| {
                ApiError::invalid_argument(
                    "In a 1:1 Chat, task_attach needs both `group` and `thread`.",
                )
            })?
        } else {
            view.thread_id.ok_or_else(|| {
                ApiError::invalid_argument(
                    "task_attach can only be called inside a Group or Board Thread",
                )
            })?
        };
        (
            thread_root,
            view.message,
            view.chat,
            neha_record::state::taint::run_external_tainted_hot(&state, run),
            writable.cross_container,
            writable.is_shared,
        )
    };
    let thread = store
        .reader()
        .thread(Some(group), thread_root)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Thread root Message"))?;
    if thread.archived_at.is_some() {
        return Err(ApiError::conflict(
            "the Thread is archived; restore it first",
        ));
    }
    let expected = neha_loop::tools::TaskCall::Attach {
        group: cross_container.then_some(group),
        thread: explicit_thread,
        title: title.clone(),
        state: requested_state,
        tags: tags.clone(),
        needs: needs.clone(),
        assignee,
    };
    let verified = task_write_approval(
        store,
        run,
        action,
        neha_loop::tools::TASK_ATTACH,
        &expected,
        cross_container,
        is_shared,
        external_taint,
    )
    .await?;
    if approved_for_shared && !verified {
        return Err(ApiError::forbidden(
            neha_record::state::CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED,
        ));
    }
    let projected_tasks = store
        .reader()
        .tasks_page_filtered(&[group], None, None, neha::surface::ArchiveFilter::Include)
        .await
        .map_err(store_error)?;
    if let Some(existing) = projected_tasks
        .iter()
        .find(|task| task.root_message == thread_root)
    {
        drop(gate);
        drop(_group_lock);
        let mut result = json!({
            "task": existing.task,
            "message": existing.root_message,
            "state": existing.state,
            "title": existing.title,
            "existing": true,
        });
        if cross_container {
            result["group"] = json!(group);
            result["thread"] = json!(thread_root);
        }
        return Ok((result, Vec::new()));
    }
    let root_msg = store
        .reader()
        .message_by_id(thread_root)
        .await
        .map_err(store_error)?
        .filter(|message| message.chat == group)
        .ok_or_else(|| ApiError::not_found("no such Thread root Message"))?;
    let origin_message = if cross_container {
        store
            .reader()
            .message_by_id(run_message)
            .await
            .map_err(store_error)?
            .filter(|message| message.chat == run_chat && message.author == Author::User(acting))
            .map(|_| run_message)
            .or_else(|| (root_msg.author == Author::User(acting)).then_some(thread_root))
    } else if root_msg.author == Author::User(acting) {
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
        let needs_complete = needs.iter().all(|need| {
            projected_tasks
                .iter()
                .find(|task| task.task == *need)
                .is_some_and(|task| task.state == TaskState::Completed)
        });
        let effective_state = match initial_state {
            TaskState::Draft => TaskState::Draft,
            TaskState::InProgress => {
                if needs_complete {
                    TaskState::InProgress
                } else {
                    TaskState::Waiting
                }
            }
            _ => {
                if needs_complete {
                    TaskState::Ready
                } else {
                    TaskState::Waiting
                }
            }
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
        let claim_after_turn = !cross_container
            && effective_state == TaskState::Ready
            && will_bot_claim_after_turn(&state, group, bot, acting, default_assignee, &tags);
        (default_assignee, effective_state, claim_after_turn)
    };
    let task_id = Id::new();
    if effective_state == TaskState::InProgress {
        tasks::require_task_status_honesty_writable(store).await?;
    }
    let command = Id::new();
    let mut result = json!({
        "task": task_id,
        "message": thread_root,
        "state": effective_state,
    });
    if cross_container {
        result["group"] = json!(group);
        result["thread"] = json!(thread_root);
    }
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
            source_group: cross_container.then_some(source_chat.unwrap_or(run_chat)),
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
    let queued = if effective_state == TaskState::Ready {
        schedule_container(
            store,
            state,
            groups,
            runs,
            group,
            plane.effective_max_concurrent_runs_per_bot(),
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

/// Moves a Task in the current Group or Board between `draft`, `ready`,
/// `in_progress`, and `blocked`, and/or refines its readable title or Bot
/// assignee without changing state when `target` is `None`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn set_state_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    action: Id,
    approved_for_shared: bool,
    task_id: Id,
    target: Option<TaskState>,
    title: Option<String>,
    assignee: Option<Id>,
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
    if let Some(target_state) = target
        && !matches!(
            target_state,
            TaskState::Draft | TaskState::Ready | TaskState::InProgress | TaskState::Blocked
        )
    {
        return Err(ApiError::invalid_argument(
            "task_set_state accepts \"draft\", \"ready\", \"in_progress\", or \"blocked\"",
        ));
    }
    let title = tasks::normalize_optional_title(title)?;
    let reason = tasks::normalize_optional_reason(reason)?;
    if target == Some(TaskState::Blocked) && reason.is_none() {
        return Err(ApiError::invalid_argument("a blocked Task needs a reason"));
    }
    if reason.is_some() && target != Some(TaskState::Blocked) {
        return Err(ApiError::invalid_argument(
            "a reason is only valid with state=\"blocked\"",
        ));
    }
    if target.is_none() && title.is_none() && assignee.is_none() {
        return Err(ApiError::invalid_argument(
            "task_set_state needs state, title, or assignee",
        ));
    }
    if matches!(target, Some(TaskState::InProgress | TaskState::Blocked)) {
        tasks::require_task_status_honesty_writable(store).await?;
    }
    let _group_lock = groups.lock_many(&[group]).await;
    let gate = runs.gate(bot).await;
    let (run_chat, run_thread, cross_container, is_shared, external_taint) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let run_view = state
            .runs
            .get(&run)
            .filter(|run| run.status.is_active())
            .ok_or_else(|| ApiError::conflict("the Run already ended"))?;
        let writable =
            neha_record::state::resolve_writable_target_container(&state, run_view, Some(group))
                .map_err(ApiError::forbidden)?;
        if writable.cross_container && writable.is_shared && !approved_for_shared {
            return Err(ApiError::forbidden(
                neha_record::state::CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED,
            ));
        }
        require_bot_can_post(&state, group, bot, acting)?;
        (
            run_view.chat,
            run_view.thread_id,
            writable.cross_container,
            writable.is_shared,
            neha_record::state::taint::run_external_tainted_hot(&state, run),
        )
    };
    let expected = neha_loop::tools::TaskCall::SetState {
        group: cross_container.then_some(group),
        task: task_id,
        state: target,
        title: title.clone(),
        assignee,
        reason: reason.clone(),
    };
    let verified = task_write_approval(
        store,
        run,
        action,
        neha_loop::tools::TASK_SET_STATE,
        &expected,
        cross_container,
        is_shared,
        external_taint,
    )
    .await?;
    if approved_for_shared && !verified {
        return Err(ApiError::forbidden(
            neha_record::state::CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED,
        ));
    }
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
    if view.archived_at.is_some() {
        return Err(ApiError::conflict("the Task is archived; restore it first"));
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
            None if target == Some(TaskState::Ready) && view.assignee.is_none() && plain_group => {
                Some(bot)
            }
            None => view.assignee,
        };
        if target != Some(TaskState::Ready) && assignee.is_some() {
            validate_task_assignee_reason(
                &state,
                view.group,
                acting,
                effective_assignee,
                target.unwrap_or(view.state),
                TaskWriter::Bot,
            )
            .map_err(ApiError::invalid_argument)?;
        }
        let next_assignee = (effective_assignee != view.assignee)
            .then_some(effective_assignee)
            .flatten();
        (effective_assignee, next_assignee)
    };
    let effective = match target {
        None => view.state,
        Some(target_state @ (TaskState::Draft | TaskState::InProgress | TaskState::Blocked)) => {
            target_state
        }
        Some(_) => {
            if crate::board::is_bound_task(&view) {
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
        }
    };
    if target.is_some() && !view.state.can_transition_to(effective) {
        return Err(ApiError::invalid_argument(format!(
            "cannot move a {} Task to {}",
            view.state.as_str(),
            effective.as_str()
        )));
    }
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
    if target.is_some() {
        drafts.push(tasks::task_state_changed_event_draft(
            Author::Bot(bot),
            Some(acting),
            TaskStateChanged {
                task: task_id,
                state: effective,
                run: None,
                bot: None,
                by: acting,
                reason: if effective == TaskState::Blocked {
                    reason.clone()
                } else {
                    None
                },
                source: Some(TaskTransitionSource::Bot),
            },
        )?);
    }
    let owns_claim = view.active_run == Some(run) && view.claimed_by == Some(bot);
    let releases_claim = owns_claim
        && matches!(
            target,
            Some(TaskState::Draft | TaskState::InProgress | TaskState::Blocked)
        );
    if releases_claim {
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
    let claim_after_turn = if (target.is_some() || next_assignee.is_some())
        && effective == TaskState::Ready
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
    if cross_container {
        result["group"] = json!(group);
        result["thread"] = json!(view.thread);
    }
    if let Some(title) = title {
        result["title"] = json!(title);
    }
    if let Some(assignee) = next_assignee {
        result["assignee"] = json!(assignee);
    }
    if drafts.is_empty() {
        drop(gate);
        drop(_group_lock);
        return Ok((result, Vec::new()));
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
    if !appended.existing && releases_claim {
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
    let queued = if (target.is_some() || next_assignee.is_some()) && effective == TaskState::Ready {
        schedule_container(
            store,
            state,
            groups,
            runs,
            group,
            plane.effective_max_concurrent_runs_per_bot(),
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
    action: Id,
    plan_title: Option<String>,
    tasks: Vec<neha_loop::tools::PlannedTask>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    write_bot_tasks(
        write,
        run,
        group,
        BotTaskWriteMode::Plan { call },
        plan_title,
        action,
        tasks,
        false,
    )
    .await
}

/// The longest pending-wake reason one Bot-facing Task row carries.
const MAX_NEXT_WAKE_REASON_CHARS: usize = 120;

fn plan_entries_from_result(result: &Value) -> Option<Vec<(Id, Id, TaskState)>> {
    let tasks = result.get("tasks")?.as_array()?;
    if tasks.len() < 2 {
        return None;
    }
    let mut entries = Vec::with_capacity(tasks.len());
    for entry in tasks {
        let task: Id = serde_json::from_value(entry.get("task")?.clone()).ok()?;
        let message: Id = serde_json::from_value(entry.get("message")?.clone()).ok()?;
        let state: TaskState = serde_json::from_value(entry.get("state")?.clone()).ok()?;
        entries.push((task, message, state));
    }
    Some(entries)
}

fn prefers_chinese(text: &str) -> bool {
    text.chars()
        .any(|character| matches!(character as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF))
}

/// Publishes the one idempotent `task_list` Card a >=2-item `task_plan`
/// creates, and annotates the tool result so the Model does not repeat it.
#[allow(clippy::too_many_arguments)]
async fn maybe_publish_plan_card(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: Id,
    group: Id,
    bot: Id,
    acting: Id,
    command: Id,
    plan_title: Option<&str>,
    entries: &[(Id, Id, TaskState)],
    first_text: &str,
    result: &mut Value,
) -> Result<(), ApiError> {
    if entries.len() < neha::record::MIN_TASK_LIST_ITEMS {
        return Ok(());
    }
    let run_chat = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let Some(view) = state.runs.get(&run) else {
            return Ok(());
        };
        if view.subagent.is_some() {
            return Ok(());
        }
        let chat = view.chat;
        if chat != group && !state.chats.contains_key(&chat) {
            return Ok(());
        }
        chat
    };
    let shown = &entries[..entries.len().min(neha::record::MAX_TASK_LIST_ITEMS)];
    let task_ids: Vec<Id> = shown.iter().map(|entry| entry.0).collect();
    let tasks = store
        .reader()
        .tasks_by_ids(&task_ids)
        .await
        .map_err(store_error)?;
    let thread_ids: Vec<Id> = shown.iter().map(|entry| entry.1).collect();
    let threads: HashMap<Id, neha_record::store::read::ThreadSnapshot> = store
        .reader()
        .threads_by_ids(&thread_ids)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|snapshot| (snapshot.thread.id, snapshot))
        .collect();
    let mut items = Vec::with_capacity(shown.len());
    for (task_id, message_id, state) in shown {
        let Some(task) = tasks.get(task_id) else {
            continue;
        };
        let preview = threads
            .get(message_id)
            .map(|snapshot| neha::entity_ref::sanitize_display_text(&snapshot.thread.preview, 120))
            .unwrap_or_default();
        let title = neha::record::fallback_task_card_title(
            task.title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty()),
            &preview,
        );
        items.push(neha::record::TaskListCardItem {
            kind: neha::record::TaskListCardItemKind::Task,
            task: Some(*task_id),
            group,
            thread: *message_id,
            title,
            state: Some(*state),
            note: None,
            note_state: None,
        });
    }
    if items.len() < neha::record::MIN_TASK_LIST_ITEMS {
        return Ok(());
    }
    let count = entries.len();
    let title = plan_title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if prefers_chinese(first_text) {
                format!("已创建 {count} 项任务")
            } else {
                format!("Created {count} Tasks")
            }
        });
    let input = neha::record::TaskListCardInput {
        title,
        items,
        preserve_order: true,
        total_count: (count > neha::record::MAX_TASK_LIST_ITEMS).then_some(count as u32),
        summary_bar: false,
    };
    let input_value = serde_json::to_value(&input).map_err(json_error)?;
    let card = neha::record::CardData {
        kind: neha::record::TASK_LIST_CARD_KIND.to_owned(),
        file: None,
        input: Some(input_value.clone()),
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
    };
    card.validate()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let card_cmd =
        Id::from_deterministic(0, &[b"task-plan-list-card:", command.as_uuid().as_bytes()]);
    let card_message = Id::new();
    let card_draft = EventDraft::new(
        EventKind::MessageAdded,
        Author::Bot(bot),
        json!({
            "message": card_message,
            "chat": run_chat,
            "text": "",
            "run": run,
            "mentions": [],
            "all_bots": false,
            "card": {
                "kind": neha::record::TASK_LIST_CARD_KIND,
                "input": input_value,
            },
        }),
    )
    .acting(acting);
    append(
        store,
        acting,
        card_cmd,
        format!("task-plan-list-card:{command}"),
        vec![card_draft],
        Some(json!({"message": card_message})),
        None,
    )
    .await?;
    result["card_presented"] = json!(true);
    result["note"] = json!(
        "A Task Status Card listing the created tasks is already shown; do not repeat the list in your reply."
    );
    Ok(())
}
/// Returns the Tasks a Group Bot may read.
/// Live execution-state snapshot derived for one Task's bound Thread.
#[derive(Clone, Debug)]
pub(crate) struct ThreadLiveSummary {
    /// Fallback title derived from the Thread's Root Message preview.
    pub(crate) fallback_title: Option<String>,
    /// When the Thread last received a Message.
    pub(crate) last_activity: neha::time::Timestamp,
    /// Live execution state (`waiting`, `running`, `failed`, or `idle`).
    pub(crate) activity: neha_record::state::LiveActivity,
    /// Which human input a `waiting` Thread is blocked on, when known.
    pub(crate) waiting_kind: Option<neha_record::state::WaitingKind>,
    /// The live state attributed to the acting User: a `waiting` Thread whose
    /// wait is private to another member is downgraded the same way Task
    /// Status hydration downgrades it, so it never waits on the viewer.
    pub(crate) viewer_activity: neha_record::state::LiveActivity,
    /// Count of running Background processes in this Thread.
    pub(crate) running_processes: usize,
    /// Author kind (`user` or `bot`) of the latest Message in this Thread.
    pub(crate) latest_author_kind: Option<&'static str>,
    /// Bounded preview of the latest Message in this Thread.
    pub(crate) latest_preview: Option<String>,
    /// When the earliest pending deferred wake fires, when one is scheduled.
    pub(crate) next_wake_at: Option<neha::time::Timestamp>,
    /// Bounded reason of that pending deferred wake, when one is scheduled.
    pub(crate) next_wake_reason: Option<String>,
}

/// Attaches a Thread's live execution fields to one Bot-facing Task JSON row.
pub(crate) fn apply_thread_live_fields(
    row: &mut serde_json::Value,
    title: Option<&str>,
    live: &ThreadLiveSummary,
) {
    row["last_activity"] = json!(live.last_activity);
    row["activity"] = json!(live.activity);
    if let Some(kind) = live.waiting_kind {
        row["waiting_kind"] = json!(kind);
    }
    if live.running_processes > 0 {
        row["running_processes"] = json!(live.running_processes);
    }
    if let Some(author) = live.latest_author_kind {
        row["latest_author_kind"] = json!(author);
    }
    if let Some(preview) = &live.latest_preview
        && title != Some(preview.as_str())
    {
        row["latest_preview"] = json!(preview);
    }
    if let Some(next_wake_at) = live.next_wake_at {
        row["next_wake_at"] = json!(next_wake_at);
    }
    if let Some(reason) = &live.next_wake_reason {
        row["next_wake_reason"] = json!(reason);
    }
}

/// The stale threshold the Task Status presentation uses for `in_progress`
/// Tasks with no recent activity.
const TASK_LIST_STALE_MICROS: i64 = 10 * 60 * 1_000_000;

/// One `task_list` summary bucket, derived from a Task's live presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskListBucket {
    NeedsYou,
    Failed,
    Running,
    NotRunning,
    Backlog,
    Completed,
}

#[derive(Default)]
struct TaskListCounts {
    needs_you: usize,
    failed: usize,
    running: usize,
    not_running: usize,
    backlog: usize,
    completed: usize,
}

fn is_terminal_task_state(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Completed | TaskState::Failed | TaskState::Canceled
    )
}

fn container_display_name(state: &State, container: Id) -> String {
    let raw = state
        .groups
        .get(&container)
        .map(|group| group.name.as_str())
        .or_else(|| {
            state
                .boards
                .get(&container)
                .map(|board| board.name.as_str())
        })
        .unwrap_or("");
    neha::entity_ref::sanitize_display_text(raw, neha::entity_ref::MAX_ENTITY_TITLE_CHARS)
}

fn container_readable_by_both(state: &State, container: Id, acting: Id, bot: Id) -> bool {
    state.reads_container(container, acting)
        && (state.manages_space(bot, acting) || state.bot_container_role(container, bot).is_some())
}

fn readable_shared_task_containers(state: &State, acting: Id, bot: Id) -> Vec<Id> {
    let mut groups = Vec::new();
    for id in state.groups.keys().copied() {
        if !state.container_archived(id)
            && state.is_threaded_container(id)
            && container_readable_by_both(state, id, acting, bot)
        {
            groups.push(id);
        }
    }
    for id in state.boards.keys().copied() {
        if !state.container_archived(id)
            && state.is_threaded_container(id)
            && container_readable_by_both(state, id, acting, bot)
        {
            groups.push(id);
        }
    }
    groups.sort_unstable();
    groups.dedup();
    groups
}

fn completed_since_cutoff(
    completed_since_hours: Option<u32>,
    now: neha::time::Timestamp,
) -> Option<neha::time::Timestamp> {
    completed_since_hours.and_then(|hours| {
        neha::time::Timestamp::from_microseconds(
            now.as_microseconds()
                .saturating_sub(i64::from(hours) * 3_600 * 1_000_000),
        )
    })
}

/// Builds the per-Thread live summary map for a set of snapshots using batched
/// process, wake, and Run-signal reads. `acting` is the viewer whose
/// `viewer_activity` follows the Task Status wait-visibility rule.
fn build_thread_live_map(
    snapshots: Vec<neha_record::store::read::ThreadSnapshot>,
    processes: &[neha_record::store::background::BackgroundProcessRow],
    wakes: &[neha_record::store::deferred_wake::DeferredWakeRow],
    run_signals: &std::collections::HashMap<(Id, Id), neha_record::state::ThreadRunSignals>,
    readable: &std::collections::HashSet<Id>,
    state: &State,
    acting: Id,
) -> std::collections::HashMap<Id, ThreadLiveSummary> {
    let mut bg_counts: std::collections::HashMap<(Id, Id), usize> =
        std::collections::HashMap::new();
    for row in processes {
        if row.status == neha_record::store::background::BackgroundProcessStatus::Running
            && readable.contains(&row.chat_id)
            && let Some(thread) = row.thread_id
        {
            *bg_counts.entry((row.chat_id, thread)).or_insert(0) += 1;
        }
    }
    let mut wake_by_thread: std::collections::HashMap<(Id, Id), (neha::time::Timestamp, String)> =
        std::collections::HashMap::new();
    for row in wakes {
        if !readable.contains(&row.chat_id) {
            continue;
        }
        if let (Some(thread), Some(due_at)) = (row.thread_id, row.due_at) {
            // The earliest pending wake is the next one, whatever order the
            // rows arrived in; its reason travels with it.
            wake_by_thread
                .entry((row.chat_id, thread))
                .and_modify(|entry| {
                    if due_at.as_microseconds() < entry.0.as_microseconds() {
                        *entry = (due_at, row.reason.clone());
                    }
                })
                .or_insert((due_at, row.reason.clone()));
        }
    }
    let mut live_map = std::collections::HashMap::with_capacity(snapshots.len());
    for snapshot in snapshots {
        let chat = snapshot.thread.chat;
        if !readable.contains(&chat) {
            continue;
        }
        let thread_id = snapshot.thread.id;
        let bg = bg_counts.get(&(chat, thread_id)).copied().unwrap_or(0);
        let wake = wake_by_thread.get(&(chat, thread_id));
        let has_deferred_wake = wake.is_some();
        let signals = run_signals.get(&(chat, thread_id)).copied();
        let (activity, waiting_kind) = neha_record::state::derive_live_activity(
            signals,
            snapshot.status,
            bg,
            has_deferred_wake,
        );
        // Mirror Task Status hydration: a wait the viewer cannot answer
        // (another member's Vault request, a control request refused for
        // them) is not a wait on them, so it must not count as `needs_you`.
        let viewer_activity = if activity == neha_record::state::LiveActivity::Waiting
            && crate::commands::task_status::thread_active_wait(state, chat, thread_id, acting)
                .is_none()
        {
            let visible_signals = signals.map(|mut signals| {
                signals.waiting = false;
                signals.waiting_kind = None;
                signals
            });
            let visible_status = if snapshot.status == neha_record::state::ChatStatus::Waiting {
                neha_record::state::ChatStatus::Idle
            } else {
                snapshot.status
            };
            neha_record::state::derive_live_activity(
                visible_signals,
                visible_status,
                bg,
                has_deferred_wake,
            )
            .0
        } else {
            activity
        };
        let fallback = neha::entity_ref::sanitize_display_text(
            &snapshot.thread.preview,
            neha::entity_ref::MAX_ENTITY_TITLE_CHARS,
        );
        let (latest_author_kind, latest_preview) =
            neha_record::state::latest_message_fields(&snapshot.thread, true);
        let next_wake_at = wake.map(|(due_at, _)| *due_at);
        let next_wake_reason = wake.and_then(|(_, reason)| {
            let cleaned =
                neha::entity_ref::sanitize_display_text(reason, MAX_NEXT_WAKE_REASON_CHARS);
            (!cleaned.is_empty()).then_some(cleaned)
        });
        live_map.insert(
            thread_id,
            ThreadLiveSummary {
                fallback_title: (!fallback.is_empty()).then_some(fallback),
                last_activity: snapshot.thread.last_activity,
                activity,
                waiting_kind,
                viewer_activity,
                running_processes: bg,
                latest_author_kind,
                latest_preview,
                next_wake_at,
                next_wake_reason,
            },
        );
    }
    live_map
}

/// Loads Tasks for one Group or Board together with each Task's bound Thread
/// live execution summary, using two bounded batch reads (zero N+1 queries).
async fn list_tasks_with_live_from_archive(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    group: Id,
    acting: Id,
    archived: neha::surface::ArchiveFilter,
    completed_since: Option<neha::time::Timestamp>,
) -> Result<
    (
        Vec<neha_record::state::TaskView>,
        std::collections::HashMap<Id, ThreadLiveSummary>,
        String,
    ),
    ApiError,
> {
    let group_name = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        group_read(&state, group, acting)?;
        container_display_name(&state, group)
    };
    let mut tasks = super::tasks_for_groups_page(
        store,
        state,
        vec![group],
        acting,
        None,
        None,
        archived,
        completed_since,
    )
    .await?;
    tasks.sort_by_key(|task| (task.created, task.task));
    if tasks.is_empty() {
        return Ok((tasks, std::collections::HashMap::new(), group_name));
    }
    let mut thread_ids: Vec<Id> = Vec::new();
    for task in &tasks {
        if !thread_ids.contains(&task.thread) {
            thread_ids.push(task.thread);
        }
    }
    let snapshots = store
        .reader()
        .threads_by_ids(&thread_ids)
        .await
        .map_err(store_error)?;
    let processes = store
        .processes()
        .background_processes_for_chat(group)
        .await
        .map_err(store_error)?;
    let wakes = store
        .deferred_wakes()
        .pending_deferred_wakes_for_chat(group)
        .await
        .map_err(store_error)?;
    let live_map = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        group_read(&state, group, acting)?;
        let run_signals = state
            .chat_thread_run_signals(group)
            .into_iter()
            .map(|(thread, signals)| ((group, thread), signals))
            .collect();
        let readable = std::collections::HashSet::from([group]);
        build_thread_live_map(
            snapshots,
            &processes,
            &wakes,
            &run_signals,
            &readable,
            &state,
            acting,
        )
    };
    Ok((tasks, live_map, group_name))
}

pub(crate) async fn list_tasks_with_live_from_bot(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    group: Id,
    acting: Id,
) -> Result<
    (
        Vec<neha_record::state::TaskView>,
        std::collections::HashMap<Id, ThreadLiveSummary>,
    ),
    ApiError,
> {
    let (tasks, live_map, _) = list_tasks_with_live_from_archive(
        store,
        state,
        group,
        acting,
        neha::surface::ArchiveFilter::Exclude,
        None,
    )
    .await?;
    Ok((tasks, live_map))
}

/// Loads Tasks across every non-archived Group or Board both `acting` and
/// `bot` can read, in bounded batch reads and one final State assembly.
async fn list_tasks_with_live_across_containers(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    acting: Id,
    bot: Id,
    archived: neha::surface::ArchiveFilter,
    completed_since: Option<neha::time::Timestamp>,
) -> Result<
    (
        Vec<neha_record::state::TaskView>,
        std::collections::HashMap<Id, ThreadLiveSummary>,
        std::collections::HashMap<Id, String>,
    ),
    ApiError,
> {
    let groups = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        readable_shared_task_containers(&state, acting, bot)
    };
    if groups.is_empty() {
        return Ok((
            Vec::new(),
            std::collections::HashMap::new(),
            std::collections::HashMap::new(),
        ));
    }
    let mut tasks = super::tasks_for_groups_page(
        store,
        state,
        groups.clone(),
        acting,
        None,
        None,
        archived,
        completed_since,
    )
    .await?;
    if tasks.is_empty() {
        return Ok((
            Vec::new(),
            std::collections::HashMap::new(),
            std::collections::HashMap::new(),
        ));
    }
    let mut thread_ids: Vec<Id> = Vec::new();
    for task in &tasks {
        if !thread_ids.contains(&task.thread) {
            thread_ids.push(task.thread);
        }
    }
    let snapshots = store
        .reader()
        .threads_by_ids(&thread_ids)
        .await
        .map_err(store_error)?;
    let processes = store
        .processes()
        .background_processes_for_chats(&groups)
        .await
        .map_err(store_error)?;
    let wakes = store
        .deferred_wakes()
        .pending_deferred_wakes_all()
        .await
        .map_err(store_error)?;
    let (still_readable, names, live_map) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let mut still_readable = std::collections::HashSet::new();
        let mut names = std::collections::HashMap::new();
        for id in &groups {
            if !state.is_threaded_container(*id)
                || state.container_archived(*id)
                || !container_readable_by_both(&state, *id, acting, bot)
            {
                continue;
            }
            still_readable.insert(*id);
            names.insert(*id, container_display_name(&state, *id));
        }
        let run_signals = state.thread_run_signals_for_chats(&still_readable);
        let live_map = build_thread_live_map(
            snapshots,
            &processes,
            &wakes,
            &run_signals,
            &still_readable,
            &state,
            acting,
        );
        (still_readable, names, live_map)
    };
    tasks.retain(|task| still_readable.contains(&task.group));
    Ok((tasks, live_map, names))
}

/// Buckets one Task by its live presentation for the acting User. `summoned`
/// says a soft summon aimed at them covers the Task, which the Task Status
/// presentation also counts as needing them.
fn task_list_bucket(
    task: &neha_record::state::TaskView,
    live: Option<&ThreadLiveSummary>,
    summoned: bool,
    now: neha::time::Timestamp,
) -> Option<TaskListBucket> {
    let state = task.state;
    let activity = live.map_or(neha_record::state::LiveActivity::Idle, |live| {
        live.viewer_activity
    });
    // A paused Task waits for the User to continue it, so it joins the
    // attention bucket, matching the Board's `boardTaskLane`.
    if state == TaskState::Paused {
        return Some(TaskListBucket::NeedsYou);
    }
    if activity == neha_record::state::LiveActivity::Waiting
        || state == TaskState::Blocked
        || summoned
    {
        return Some(TaskListBucket::NeedsYou);
    }
    if state == TaskState::Failed {
        return Some(TaskListBucket::Failed);
    }
    if matches!(state, TaskState::Claimed | TaskState::InProgress) {
        if activity == neha_record::state::LiveActivity::Idle
            && let Some(live) = live
        {
            // Defensive: `derive_live_activity` never reports `idle` while a
            // deferred wake is pending, so this is false today. It keeps the
            // bucket textually aligned with the frontend's `hasUnexpiredWake`.
            let has_future_wake = live.next_wake_at.is_some_and(|at| at > now);
            let stalled = now
                .as_microseconds()
                .saturating_sub(live.last_activity.as_microseconds())
                >= TASK_LIST_STALE_MICROS;
            if !has_future_wake && stalled {
                return Some(TaskListBucket::NotRunning);
            }
        }
        return Some(TaskListBucket::Running);
    }
    if activity == neha_record::state::LiveActivity::Running {
        return Some(TaskListBucket::Running);
    }
    match state {
        TaskState::Waiting | TaskState::Ready | TaskState::Draft => Some(TaskListBucket::Backlog),
        TaskState::Completed => Some(TaskListBucket::Completed),
        TaskState::Canceled
        | TaskState::Claimed
        | TaskState::InProgress
        | TaskState::Blocked
        | TaskState::Failed
        | TaskState::Paused => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn task_list_result(
    tasks: Vec<neha_record::state::TaskView>,
    live_map: &std::collections::HashMap<Id, ThreadLiveSummary>,
    group_names: &std::collections::HashMap<Id, String>,
    activity: Option<&str>,
    mine_only: bool,
    bot: Id,
    states: &[TaskState],
    completed_cutoff: Option<neha::time::Timestamp>,
    summons: &[neha_space_api::responses::SummonAttentionItem],
    now: neha::time::Timestamp,
    limit: u32,
) -> serde_json::Value {
    let terminal_query = states.iter().any(|state| is_terminal_task_state(*state));
    let mut kept = Vec::new();
    let mut counts = TaskListCounts::default();
    for task in tasks {
        if task.archived_at.is_some() && !(terminal_query && is_terminal_task_state(task.state)) {
            continue;
        }
        if mine_only && task.claimed_by != Some(bot) && task.assignee != Some(bot) {
            continue;
        }
        if !states.is_empty() && !states.contains(&task.state) {
            continue;
        }
        if let Some(activity) = activity {
            let Some(live) = live_map.get(&task.thread) else {
                continue;
            };
            let matches = matches!(
                (activity, live.activity),
                ("waiting", neha_record::state::LiveActivity::Waiting)
                    | ("running", neha_record::state::LiveActivity::Running)
                    | ("failed", neha_record::state::LiveActivity::Failed)
                    | ("idle", neha_record::state::LiveActivity::Idle)
            );
            if !matches {
                continue;
            }
        }
        if let Some(cutoff) = completed_cutoff
            && task.state == TaskState::Completed
            && task.state_changed_at.unwrap_or(task.created) < cutoff
        {
            continue;
        }
        // A soft summon aimed at the viewer counts exactly where the Task
        // Status presentation counts `has_active_summon`: an otherwise idle,
        // non-terminal Task that asks them for a decision.
        let live = live_map.get(&task.thread);
        let summoned = !is_terminal_task_state(task.state)
            && live
                .is_none_or(|live| live.viewer_activity == neha_record::state::LiveActivity::Idle)
            && summons.iter().any(|summon| {
                summon.kind.is_some()
                    && summon.conversation == task.group
                    && (summon.thread == Some(task.thread) || summon.tasks.contains(&task.task))
            });
        match task_list_bucket(&task, live, summoned, now) {
            Some(TaskListBucket::NeedsYou) => counts.needs_you += 1,
            Some(TaskListBucket::Failed) => counts.failed += 1,
            Some(TaskListBucket::Running) => counts.running += 1,
            Some(TaskListBucket::NotRunning) => counts.not_running += 1,
            Some(TaskListBucket::Backlog) => counts.backlog += 1,
            Some(TaskListBucket::Completed) => counts.completed += 1,
            None => {}
        }
        kept.push(task);
    }
    let total_count = kept.len();
    // Truncation keeps the newest Tasks, in every filter combination: a
    // default call must never drop the latest work a board overview or daily
    // report asks for. Rows keep the baseline `(created, task)` ascending
    // order, while `total_count`, `truncated`, and the counts describe the
    // whole filtered set.
    kept.sort_by_key(|task| std::cmp::Reverse((task.created, task.task)));
    let limit = usize::try_from(limit).unwrap_or(usize::MAX).max(1);
    kept.truncate(limit);
    kept.sort_by_key(|task| (task.created, task.task));
    let rows: Vec<serde_json::Value> = kept
        .iter()
        .map(|task| {
            let title = task
                .title
                .as_deref()
                .map(|title| {
                    neha::entity_ref::sanitize_display_text(
                        title,
                        neha::entity_ref::MAX_ENTITY_TITLE_CHARS,
                    )
                })
                .filter(|title| !title.is_empty());
            let mut row = json!(task);
            row["group_name"] = json!(
                group_names
                    .get(&task.group)
                    .map(String::as_str)
                    .unwrap_or("")
            );
            if let Some(live) = live_map.get(&task.thread) {
                apply_thread_live_fields(&mut row, title.as_deref(), live);
            }
            row
        })
        .collect();
    let truncated = total_count > rows.len();
    json!({
        "tasks": rows,
        "counts_by_state": {
            "needs_you": counts.needs_you,
            "failed": counts.failed,
            "running": counts.running,
            "not_running": counts.not_running,
            "backlog": counts.backlog,
            "completed": counts.completed,
        },
        "total_count": total_count,
        "truncated": truncated,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn list_from_bot(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    group: Id,
    acting: Id,
    bot: Id,
    activity: Option<String>,
    mine_only: bool,
    states: &[TaskState],
    completed_since_hours: Option<u32>,
    limit: u32,
) -> Result<serde_json::Value, ApiError> {
    let now = neha::time::Timestamp::now();
    let completed_cutoff = completed_since_cutoff(completed_since_hours, now);
    let terminal_query = states.iter().any(|state| is_terminal_task_state(*state));
    let archived = if terminal_query {
        neha::surface::ArchiveFilter::Include
    } else {
        neha::surface::ArchiveFilter::Exclude
    };
    let (tasks, live_map, group_name) =
        list_tasks_with_live_from_archive(store, state, group, acting, archived, completed_cutoff)
            .await?;
    let group_names = std::collections::HashMap::from([(group, group_name)]);
    let summons = crate::commands::active_summons_for_account(store, state, acting).await?;
    Ok(task_list_result(
        tasks,
        &live_map,
        &group_names,
        activity.as_deref(),
        mine_only,
        bot,
        states,
        completed_cutoff,
        &summons,
        now,
        limit,
    ))
}

/// Lists Tasks across every non-archived Group or Board both `acting` and
/// `bot` can read. Used when a 1:1 Chat omits `group`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn list_from_bot_cross_container(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    acting: Id,
    bot: Id,
    activity: Option<String>,
    mine_only: bool,
    states: &[TaskState],
    completed_since_hours: Option<u32>,
    limit: u32,
) -> Result<serde_json::Value, ApiError> {
    let now = neha::time::Timestamp::now();
    let completed_cutoff = completed_since_cutoff(completed_since_hours, now);
    let terminal_query = states.iter().any(|state| is_terminal_task_state(*state));
    let archived = if terminal_query {
        neha::surface::ArchiveFilter::Include
    } else {
        neha::surface::ArchiveFilter::Exclude
    };
    let (tasks, live_map, group_names) = list_tasks_with_live_across_containers(
        store,
        state,
        acting,
        bot,
        archived,
        completed_cutoff,
    )
    .await?;
    let summons = crate::commands::active_summons_for_account(store, state, acting).await?;
    Ok(task_list_result(
        tasks,
        &live_map,
        &group_names,
        activity.as_deref(),
        mine_only,
        bot,
        states,
        completed_cutoff,
        &summons,
        now,
        limit,
    ))
}

/// Settles the Task one Bot Run owns.
///
/// A released Task is Ready again while the releasing Run keeps working, so
/// the container is scheduled once the write lands: an idle claimant takes it
/// at once. Returns the result and the Bots whose pumps the pass queued.
pub(crate) async fn settle_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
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
    let reason = tasks::normalize_optional_reason(reason)?;
    let _group_lock = groups.lock_many(&[group]).await;
    let gate = runs.gate(bot).await;
    let run_chat = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let Some(live) = state.runs.get(&run).filter(|run| run.status.is_active()) else {
            return Err(ApiError::conflict("the Run already ended"));
        };
        live.chat
    };
    let view = load_task(store, task_id).await?;
    // A bound Run settles only the Task it owns. Separately, an unbound
    // `in_progress` Task whose assignee Bot reports failure has no claim to
    // resolve, so it follows the explicit completion authority instead.
    let in_progress_fail = target == TaskState::Failed
        && view.state == TaskState::InProgress
        && view.active_run.is_none();
    if in_progress_fail {
        if view.group != group || view.group != run_chat {
            return Err(ApiError::not_found("no such Task in this Group or Board"));
        }
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        require_bot_can_post(&state, view.group, bot, acting)?;
        if view.assignee.is_some_and(|assignee| assignee != bot) {
            return Err(ApiError::forbidden(
                "only the Task's assignee Bot can fail it",
            ));
        }
        let allowed = acting == view.owner
            || state
                .container_role(view.group, acting)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Manage));
        if !allowed {
            return Err(ApiError::forbidden(
                "only the Task owner or a Group manager fails it",
            ));
        }
    } else {
        if view.active_run != Some(run) || view.claimed_by != Some(bot) {
            return Err(ApiError::forbidden("this Run does not own the Task"));
        }
        if view.owner != acting {
            return Err(ApiError::forbidden("the Task belongs to another User"));
        }
    }
    if view.archived_at.is_some() {
        return Err(ApiError::conflict("the Task is archived; restore it first"));
    }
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
                by: acting,
                reason,
                source: Some(TaskTransitionSource::Bot),
            })
            .map_err(json_error)?,
        )
        .acting(acting),
    ];
    if !in_progress_fail {
        let view = load_task(store, task_id).await?;
        if view.archived_at.is_some() {
            return Err(ApiError::conflict("the Task is archived; restore it first"));
        }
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
    drop(gate);
    drop(_group_lock);
    if !appended.existing {
        crate::commands::cleanup::release_ended_executions(
            &plane.runs,
            &plane.screens,
            &appended.events,
        );
        if in_progress_fail {
            if let Some(worker) = &plane.worker_runtime {
                worker.clear_deferred_wakes_for_thread(view.group, view.thread);
            }
            crate::commands::deferred_wake::reset_scope(plane, view.group, Some(view.thread)).await;
        }
    }
    let queued = if target == TaskState::Ready {
        schedule_container(
            store,
            state,
            groups,
            runs,
            view.group,
            plane.effective_max_concurrent_runs_per_bot(),
        )
        .await?
    } else {
        Vec::new()
    };
    Ok((result, queued))
}

/// Explicitly completes a Task from a Bot tool.
///
/// The gate runs inside the Group lock and the Bot's Run gate: an active
/// Subagent, an undelivered child result, an unanswered wait, or a running
/// `notify_on_exit` background process refuses the call. A bound claim the
/// calling Run owns ends its child lanes except the caller's own turn, exactly
/// as a release does.
pub(crate) async fn complete_from_bot(
    write: BoardWrite<'_>,
    run: BoardRun,
    group: Id,
    task_id: Id,
    summary: Option<String>,
) -> Result<(serde_json::Value, Vec<Id>), ApiError> {
    let BoardWrite {
        store,
        state,
        groups,
        runs,
        plane,
    } = write;
    let BoardRun { bot, run, acting } = run;
    let summary = tasks::normalize_optional_reason(summary)?;
    tasks::require_task_status_honesty_writable(store).await?;
    let _group_lock = groups.lock_many(&[group]).await;
    let gate = runs.gate(bot).await;
    let live = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        state
            .runs
            .get(&run)
            .is_some_and(|run| run.status.is_active())
    };
    if !live {
        return Err(ApiError::conflict("the Run already ended"));
    }
    let view = load_task(store, task_id).await?;
    if view.group != group {
        return Err(ApiError::not_found("no such Task in this Group or Board"));
    }
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        require_bot_can_post(&state, group, bot, acting)?;
        let allowed = acting == view.owner
            || state
                .container_role(group, acting)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Manage));
        if !allowed {
            return Err(ApiError::forbidden(
                "only the Task owner or a Group manager completes it",
            ));
        }
    }
    if view.archived_at.is_some() {
        return Err(ApiError::conflict("the Task is archived; restore it first"));
    }
    if view.state == TaskState::Canceled {
        return Err(ApiError::invalid_argument(
            "a canceled Task cannot be completed",
        ));
    }
    if view.state == TaskState::Paused {
        return Err(ApiError::invalid_argument(
            "a paused Task must be continued before it can be completed",
        ));
    }
    if view.state == TaskState::Completed {
        return Ok((
            json!({"task": task_id, "state": TaskState::Completed}),
            Vec::new(),
        ));
    }
    if view.active_run.is_some() && view.active_run != Some(run) {
        return Err(ApiError::conflict("another active Run owns this Task"));
    }
    // Hard gate: reuse the claim snapshot plus the Thread's own work. An
    // unbound `in_progress` Task has an empty claim chain, so its snapshot
    // reports no children and no undelivered results; the Thread checks below
    // close that blind spot for both bound and unbound Tasks.
    let snapshot = crate::board::snapshot(
        store.backend(),
        state,
        &view,
        &crate::board::Batch::default(),
        &HashMap::new(),
    )
    .await
    .map_err(store_error)?;
    let (subagents, waiting_ids) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let subagents = state
            .runs
            .values()
            .filter(|run| {
                run.chat == view.group
                    && run.thread_id.unwrap_or(run.message) == view.thread
                    && run.subagent.is_some()
                    && run.status.is_active()
            })
            .count();
        let waiting: Vec<Id> = state
            .runs
            .values()
            .filter(|run| {
                run.chat == view.group
                    && run.thread_id.unwrap_or(run.message) == view.thread
                    && run.status == neha::record::RunStatus::Waiting
            })
            .map(|run| run.id)
            .collect();
        (subagents, waiting)
    };
    let (approvals, vault_requests) = if waiting_ids.is_empty() {
        (HashMap::new(), HashMap::new())
    } else {
        let reader = store.backend().reader();
        let approvals = reader
            .latest_approvals_for_runs(&waiting_ids)
            .await
            .map_err(store_error)?;
        let requests = reader
            .vault_requests_for_runs(&waiting_ids)
            .await
            .map_err(store_error)?;
        let mut by_id = HashMap::new();
        for request in requests {
            by_id.insert(request.request, request);
        }
        (approvals, by_id)
    };
    let pending_waits = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        state
            .runs
            .values()
            .filter(|run| waiting_ids.contains(&run.id))
            .filter(|run| {
                if let Some(wait) = &run.waiting {
                    match (wait.reason, wait.answer) {
                        (
                            neha::record::RunWaitReason::ControlRequest,
                            Some(neha::record::ControlAnswer::NotNow),
                        ) => {}
                        (neha::record::RunWaitReason::ControlRequest, _) => return true,
                        (
                            neha::record::RunWaitReason::Control,
                            Some(neha::record::ControlAnswer::TakeControl),
                        ) => return true,
                        _ => {}
                    }
                }
                if run.approval.is_some_and(|approval| {
                    approvals.get(&run.id).is_some_and(|view| {
                        view.approval == approval && view.decided.is_none() && !view.expired
                    })
                }) {
                    return true;
                }
                if run.question.is_some_and(|question| {
                    state
                        .questions
                        .get(&question)
                        .is_some_and(|view| view.pending())
                }) {
                    return true;
                }
                run.vault_request.is_some_and(|request| {
                    vault_requests
                        .get(&request)
                        .is_some_and(|view| view.pending())
                })
            })
            .count()
    };
    let pending_deliveries = store
        .backend()
        .reader()
        .pending_deliveries(neha_record_sql::store::read::PendingDeliveryQuery {
            bot,
            chat: Some(view.group),
            acting: None,
            cancelled: false,
        })
        .await
        .map_err(store_error)?
        .into_iter()
        .filter(|child| !child.delivered && child.thread_id.unwrap_or(child.message) == view.thread)
        .count();
    let running_processes = store
        .backend()
        .background_processes_for_bot(bot)
        .await
        .map_err(store_error)?
        .into_iter()
        .filter(|row| {
            row.status == neha_record::store::background::BackgroundProcessStatus::Running
                && row.notify_on_exit
                && row.chat_id == view.group
                && row.thread_id.unwrap_or(row.origin_message_id) == view.thread
                && row.acting_user_id == acting
        })
        .count();
    let pending_deferred_wakes = store
        .deferred_wakes()
        .pending_deferred_wakes_for_scope(view.group, Some(view.thread))
        .await
        .map_err(store_error)?
        .into_iter()
        .filter(|row| row.bot_id == bot)
        .count();
    let active_subagents = snapshot.active_children.max(subagents);
    let undelivered = snapshot.undelivered.max(pending_deliveries);
    let unanswered = usize::from(snapshot.waiting).max(pending_waits);
    if pending_deferred_wakes > 0 {
        return Err(ApiError::conflict(
            "cannot complete Task while a scheduled deferred wake is still pending; cancel it with schedule_wake(cancel: true) first".to_owned(),
        ));
    }
    if active_subagents > 0 || undelivered > 0 || unanswered > 0 || running_processes > 0 {
        return Err(ApiError::conflict(format!(
            "cannot complete Task while {active_subagents} Subagent, {undelivered} undelivered result, {unanswered} unanswered wait, and {running_processes} background process are still active; wait for them or stop them first",
        )));
    }
    let result = json!({"task": task_id, "state": TaskState::Completed});
    let command = Id::new();
    let mut drafts = vec![
        EventDraft::new(
            EventKind::TaskStateChanged,
            Author::Bot(bot),
            serde_json::to_value(TaskStateChanged {
                task: task_id,
                state: TaskState::Completed,
                run: None,
                bot: Some(bot),
                by: acting,
                reason: summary.clone(),
                source: Some(TaskTransitionSource::Bot),
            })
            .map_err(json_error)?,
        )
        .acting(acting),
    ];
    if view.active_run.is_some() {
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
    let mut transitioned = std::collections::HashSet::from([task_id]);
    let completed = std::collections::HashSet::from([task_id]);
    drafts.extend(
        crate::board::ready_dependents(
            store.backend(),
            &view,
            Author::Bot(bot),
            &mut transitioned,
            &completed,
            Some(TaskTransitionSource::Runtime),
        )
        .await
        .map_err(store_error)?,
    );
    let appended = append(
        store,
        acting,
        command,
        format!("board.tool.complete:{command}"),
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    drop(gate);
    drop(_group_lock);
    if !appended.existing {
        crate::commands::cleanup::release_ended_executions(
            &plane.runs,
            &plane.screens,
            &appended.events,
        );
        if let Some(worker) = &plane.worker_runtime {
            worker.clear_deferred_wakes_for_thread(view.group, view.thread);
        }
    }
    let queued = schedule_container(
        store,
        state,
        groups,
        runs,
        view.group,
        plane.effective_max_concurrent_runs_per_bot(),
    )
    .await?;
    Ok((result, queued))
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::id::Id;
    use neha::record::TaskState;
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use neha_record::state::TaskView;

    fn task(state: TaskState) -> TaskView {
        TaskView {
            task: Id::new(),
            group: Id::new(),
            root_message: Id::new(),
            origin_message: None,
            external_taint: None,
            state_changed_at: None,
            thread: Id::new(),
            title: None,
            owner: Id::new(),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            state,
            active_run: None,
            claimed_by: None,
            created: Timestamp::UNIX_EPOCH,
            changed_seq: Seq::from_i64(1).unwrap(),
            state_reason: None,
            state_history: None,
            archived_at: None,
            work_plan_summary: None,
        }
    }

    #[test]
    fn a_paused_task_counts_as_attention_not_backlog() {
        assert_eq!(
            task_list_bucket(&task(TaskState::Paused), None, false, Timestamp::UNIX_EPOCH),
            Some(TaskListBucket::NeedsYou)
        );
        assert_eq!(
            task_list_bucket(&task(TaskState::Ready), None, false, Timestamp::UNIX_EPOCH),
            Some(TaskListBucket::Backlog)
        );
    }
}
