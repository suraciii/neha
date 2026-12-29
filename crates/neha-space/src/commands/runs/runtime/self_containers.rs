//! Private solo Board and Group creation for non-Primary Bots.
//!
//! In an owner's 1:1 attended Chat, a non-Primary Bot may upgrade the current
//! work into a private Board (owned by the acting User, with this Bot as sole
//! claimant/member) or a private Group (owned by the acting User, with this
//! Bot as sole Bot member). The offer check reads Hot state only; execution
//! re-verifies the gate under the management lock and fails closed.

use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, GroupRole, TASK_CARD_KIND, TaskCardReference, TaskState,
};
use neha::surface::GroupCreate;
use neha_loop::tools::SelfContainerCall;
use neha_record::state::{State, StateAccess, StateRef};
use serde_json::{Value, json};

use crate::commands::plane::CommandPlane;
use crate::commands::{
    BoardCreateInput, BotTaskOrigin, CommandEnvelope, TaskCreateOptions, append, json_error,
    store_error,
};
use crate::error::ApiError;
use neha_bot::run::RunLog;

/// Refusal message returned when a Run does not meet the self-container gate.
pub(crate) const SELF_CONTAINER_GATE_REFUSAL: &str = "creating a private Board or Group from this Bot is available only to a non-Primary Bot in its owner's 1:1 attended Chat";

/// Returns why one Run may not use `create_board` / `create_group` /
/// `list_my_groups` / `create_task` (or non-Primary `present_action`), or
/// `None` when it may.
///
/// Reuses the exact owner 1:1 attended Chat predicate of `skill_save` and
/// excludes Primary Bots (which already hold full Space management).
pub(crate) fn self_containers_gate_refusal(
    state: &State,
    bot: Id,
    acting: Id,
    chat: Id,
    run: Option<Id>,
) -> Option<&'static str> {
    if state.manages_space(bot, acting) {
        return Some(SELF_CONTAINER_GATE_REFUSAL);
    }
    super::skill_save::skill_save_gate_refusal(state, bot, acting, chat, run)
        .map(|_| SELF_CONTAINER_GATE_REFUSAL)
}

/// Returns whether the built-in `containers` group may be offered to this Run.
///
/// Offer reads Hot state only and fails closed when locked.
pub(crate) fn self_containers_tools_open(
    state: StateRef<'_>,
    bot: Id,
    acting: Id,
    chat: Option<Id>,
    run: Option<Id>,
) -> bool {
    let (Some(chat), Some(run)) = (chat, run) else {
        return false;
    };
    let Ok(state) = state.read() else {
        return false;
    };
    self_containers_gate_refusal(&state, bot, acting, chat, Some(run)).is_none()
}

/// Derives a safe display title for a `task_ref` Card when no explicit Task
/// title was supplied (never returning control chars or bare `@mention` text).
pub(crate) fn fallback_task_card_title(title: Option<&str>, text: &str) -> String {
    if let Some(explicit) = title.map(str::trim).filter(|value| !value.is_empty()) {
        return explicit.to_owned();
    }
    text.lines()
        .filter_map(|line| {
            let cleaned: String = line
                .trim()
                .chars()
                .filter(|ch| !ch.is_control())
                .take(neha::record::MAX_TASK_TITLE_CHARS)
                .collect();
            let cleaned = cleaned.trim();
            (!cleaned.is_empty() && neha::record::validate_task_title(Some(cleaned), false).is_ok())
                .then(|| cleaned.to_owned())
        })
        .next()
        .unwrap_or_else(|| "Task".to_owned())
}

/// Posts an idempotent clickable `task_ref` Card into a 1:1 Chat pointing to
/// a newly created Task and its Thread.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn post_task_ref_card(
    context: &crate::commands::Core<'_>,
    log: &RunLog<'_>,
    domain_tag: &[u8],
    action: Id,
    task_id: Id,
    group_id: Id,
    thread_id: Id,
    card_title: String,
    final_state: TaskState,
) -> Result<Id, ApiError> {
    post_task_ref_card_raw(
        context,
        log.bot,
        log.acting,
        log.chat,
        domain_tag,
        action,
        task_id,
        group_id,
        thread_id,
        card_title,
        final_state,
    )
    .await
}

/// Posts an idempotent clickable `task_ref` Card using explicit `(bot, acting, chat)`
/// ids so startup crash recovery can finish an interrupted Task-card write.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn post_task_ref_card_raw(
    context: &crate::commands::Core<'_>,
    bot: Id,
    acting: Id,
    chat: Id,
    domain_tag: &[u8],
    action: Id,
    task_id: Id,
    group_id: Id,
    thread_id: Id,
    card_title: String,
    final_state: TaskState,
) -> Result<Id, ApiError> {
    let card_cmd = Id::from_deterministic(0, &[domain_tag, action.as_uuid().as_bytes()]);
    let card_message = Id::new();
    let card_input = serde_json::to_value(TaskCardReference {
        task: task_id,
        group: group_id,
        thread: thread_id,
        title: card_title,
        state: final_state,
    })
    .map_err(json_error)?;
    let card_draft = EventDraft::new(
        EventKind::MessageAdded,
        Author::Bot(bot),
        json!({
            "message": card_message,
            "chat": chat,
            "text": "",
            "mentions": [],
            "all_bots": false,
            "card": {
                "kind": TASK_CARD_KIND,
                "input": card_input,
            },
        }),
    )
    .acting(acting);
    let card_appended = append(
        context.store,
        acting,
        card_cmd,
        format!("task-ref-card:{task_id}"),
        vec![card_draft],
        Some(json!({"message": card_message, "task": task_id})),
        None,
    )
    .await?;
    let card_message = if card_appended.existing {
        context
            .store
            .command(card_cmd)
            .await
            .map_err(store_error)?
            .and_then(|record| record.result)
            .and_then(|value| {
                value
                    .get("message")
                    .and_then(Value::as_str)
                    .and_then(|raw| raw.parse::<Id>().ok())
            })
            .unwrap_or(card_message)
    } else {
        card_message
    };
    Ok(card_message)
}

/// Executes one self-container call for an eligible non-Primary Bot after
/// rechecking its gate under the management lock.
pub(crate) async fn execute(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SelfContainerCall,
) -> Result<Value, ApiError> {
    let management = plane.locks.management().await;
    let (run_message, external_taint) = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(reason) =
            self_containers_gate_refusal(&state, log.bot, log.acting, log.chat, Some(log.run))
        {
            return Err(ApiError::forbidden(reason));
        }
        let message = state.runs.get(&log.run).map(|run| run.message);
        let tainted = neha_record::state::taint::run_external_tainted_hot(&state, log.run);
        (message, tainted)
    };

    if matches!(call, SelfContainerCall::ListMyGroups) {
        let mut containers: Vec<(Id, &'static str, String, Option<String>)> = {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let mut rows: Vec<(Id, &'static str, String, Option<String>)> = state
                .groups
                .values()
                .filter(|group| {
                    !group.archived
                        && state
                            .bot_container_role(group.id, log.bot)
                            .is_some_and(|role| role.includes(GroupRole::Post))
                        && state
                            .container_role(group.id, log.acting)
                            .is_some_and(|role| role.includes(GroupRole::Post))
                })
                .map(|group| {
                    (
                        group.id,
                        "group",
                        group.name.clone(),
                        group.description.clone(),
                    )
                })
                .collect();
            rows.extend(
                state
                    .boards
                    .values()
                    .filter(|board| {
                        board.standalone
                            && !board.archived
                            && state
                                .bot_container_role(board.board, log.bot)
                                .is_some_and(|role| role.includes(GroupRole::Post))
                            && state
                                .container_role(board.board, log.acting)
                                .is_some_and(|role| role.includes(GroupRole::Post))
                    })
                    .map(|board| {
                        (
                            board.board,
                            "board",
                            board.name.clone(),
                            board.description.clone(),
                        )
                    }),
            );
            rows
        };
        containers.sort_by(|left, right| left.2.cmp(&right.2).then_with(|| left.0.cmp(&right.0)));
        let group_ids: Vec<Id> = containers.iter().map(|(id, _, _, _)| *id).collect();
        let tasks = if group_ids.is_empty() {
            Vec::new()
        } else {
            plane
                .store
                .reader()
                .tasks_for_groups(&group_ids, false)
                .await
                .map_err(store_error)?
        };
        let mut counts: std::collections::HashMap<Id, usize> = std::collections::HashMap::new();
        for task in tasks {
            *counts.entry(task.group).or_insert(0) += 1;
        }
        let listed: Vec<Value> = containers
            .into_iter()
            .map(|(group, kind, name, description)| {
                let mut item = json!({
                    "group": group,
                    "kind": kind,
                    "name": name,
                    "task_count": counts.get(&group).copied().unwrap_or(0),
                });
                if let Some(description) = description {
                    item["description"] = json!(description);
                }
                item
            })
            .collect();
        return Ok(json!({ "groups": listed }));
    }

    let account = plane.acting_account(log.acting)?;
    let mut context = plane.context(action);
    // The handler is called under the lock this tool already holds, so the
    // hold moves into the context instead of a flag claiming it.
    context.hold_management(management);

    let (result, queued) = match call {
        SelfContainerCall::CreateBoard(arguments) => {
            let create_cmd =
                Id::from_deterministic(0, &[b"self-container-board", action.as_uuid().as_bytes()]);
            let fingerprint = format!(
                "self-board:{}:{}:{}",
                log.bot,
                arguments.name,
                arguments.description.as_deref().unwrap_or("")
            );
            let mut outcome = crate::commands::board_create(
                CommandEnvelope {
                    context: &context.board_env(),
                    account: &account,
                    command_id: create_cmd,
                    fingerprint,
                },
                BoardCreateInput {
                    name: arguments.name,
                    description: arguments.description,
                    users: Vec::new(),
                    bots: vec![log.bot],
                    claimants: vec![log.bot],
                    tags: arguments.tags,
                    public: false,
                },
            )
            .await?;

            let mut queued = outcome.queued;
            let mut canvas_saved = false;
            if let Some(content) = arguments.canvas
                && !content.is_empty()
                && let Some(board_id) = outcome
                    .result
                    .get("board")
                    .and_then(Value::as_str)
                    .and_then(|raw| raw.parse::<Id>().ok())
            {
                let canvas_cmd = Id::from_deterministic(
                    0,
                    &[b"self-container-board-canvas", action.as_uuid().as_bytes()],
                );
                let canvas_outcome = match crate::commands::board_canvas_save(
                    CommandEnvelope {
                        context: &context.board_env(),
                        account: &account,
                        command_id: canvas_cmd,
                        fingerprint: format!("self-board-canvas:{board_id}:{}", content.len()),
                    },
                    board_id,
                    0,
                    content,
                )
                .await
                {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        for bot in queued {
                            plane.runs.enqueue_deps(log.deps, bot);
                        }
                        return Err(error.with_prelude(format!(
                            "already committed: Board {board_id}; do not repeat it"
                        )));
                    }
                };
                queued.extend(canvas_outcome.queued);
                canvas_saved = true;
            }
            if let Some(object) = outcome.result.as_object_mut() {
                object.insert("canvas_saved".to_owned(), json!(canvas_saved));
            }
            (outcome.result, queued)
        }
        SelfContainerCall::CreateGroup(arguments) => {
            let create_cmd =
                Id::from_deterministic(0, &[b"self-container-group", action.as_uuid().as_bytes()]);
            let fingerprint = format!(
                "self-group:{}:{}:{}",
                log.bot,
                arguments.name,
                arguments.description.as_deref().unwrap_or("")
            );
            let mut outcome = crate::commands::group_create(
                &context.chats_env(),
                &account,
                create_cmd,
                fingerprint,
                GroupCreate {
                    name: arguments.name,
                    description: arguments.description,
                    users: Vec::new(),
                    bots: vec![log.bot],
                    public: false,
                },
            )
            .await?;
            let mut queued = outcome.queued;
            let mut canvas_saved = false;
            if let Some(content) = arguments.canvas
                && !content.is_empty()
                && let Some(group_id) = outcome
                    .result
                    .get("group")
                    .and_then(Value::as_str)
                    .and_then(|raw| raw.parse::<Id>().ok())
            {
                let canvas_cmd = Id::from_deterministic(
                    0,
                    &[b"self-container-group-canvas", action.as_uuid().as_bytes()],
                );
                let canvas_outcome = match crate::commands::group_canvas_save(
                    &context.chats_env(),
                    &account,
                    canvas_cmd,
                    format!("self-group-canvas:{group_id}:{}", content.len()),
                    group_id,
                    0,
                    content,
                )
                .await
                {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        for bot in queued {
                            plane.runs.enqueue_deps(log.deps, bot);
                        }
                        return Err(error.with_prelude(format!(
                            "already committed: Group {group_id}; do not repeat it"
                        )));
                    }
                };
                queued.extend(canvas_outcome.queued);
                canvas_saved = true;
            }
            if let Some(object) = outcome.result.as_object_mut() {
                object.insert("canvas_saved".to_owned(), json!(canvas_saved));
            }
            (outcome.result, queued)
        }
        SelfContainerCall::CreateTask(arguments) => {
            // Confirm this Bot and the acting User both hold Post in the target
            // container and that it is not archived.
            {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                if !state.is_threaded_container(arguments.group)
                    || state.container_archived(arguments.group)
                {
                    return Err(ApiError::not_found(
                        "no such active Group or Board (call list_my_groups first)",
                    ));
                }
                if !state
                    .bot_container_role(arguments.group, log.bot)
                    .is_some_and(|role| role.includes(GroupRole::Post))
                {
                    return Err(ApiError::forbidden(
                        "this Bot does not belong to that Group or Board",
                    ));
                }
                if !state
                    .container_role(arguments.group, log.acting)
                    .is_some_and(|role| role.includes(GroupRole::Post))
                {
                    return Err(ApiError::forbidden(
                        "the User cannot post in that Group or Board",
                    ));
                }
            }
            let assignee = arguments.assignee.or(Some(log.bot));
            let title = arguments.title.clone();
            let card_title = fallback_task_card_title(title.as_deref(), &arguments.text);
            let create_cmd =
                Id::from_deterministic(0, &[b"self-container-task", action.as_uuid().as_bytes()]);
            let fingerprint = format!(
                "self-task:{}:{}:{}:{}",
                log.bot,
                arguments.group,
                title.as_deref().unwrap_or(""),
                arguments.text.len()
            );
            let outcome = crate::commands::task_create_from_bot(
                CommandEnvelope {
                    context: &context.board_env(),
                    account: &account,
                    command_id: create_cmd,
                    fingerprint,
                },
                arguments.group,
                arguments.text,
                assignee,
                arguments.tags,
                arguments.needs,
                TaskCreateOptions {
                    title: title.clone(),
                    state: arguments.state,
                    start_run: arguments.start_run,
                    file_ids: arguments.file_ids,
                    source_chat: None,
                },
                BotTaskOrigin {
                    bot: log.bot,
                    origin_message: run_message,
                    external_taint,
                    source_chat: Some(log.chat),
                },
            )
            .await?;

            let task_id = outcome
                .result
                .get("task")
                .and_then(Value::as_str)
                .and_then(|raw| raw.parse::<Id>().ok())
                .ok_or_else(|| ApiError::internal("task_create result missing task id"))?;
            let thread_id = outcome
                .result
                .get("message")
                .and_then(Value::as_str)
                .and_then(|raw| raw.parse::<Id>().ok())
                .ok_or_else(|| ApiError::internal("task_create result missing thread id"))?;
            let final_state: TaskState = outcome
                .result
                .get("state")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or(TaskState::Ready);

            // Post a live clickable Task Reference Card into the 1:1 Chat so
            // the User can jump straight into the Task's Thread.
            let card_message = match post_task_ref_card(
                context.core(),
                log,
                b"self-container-task-card",
                action,
                task_id,
                arguments.group,
                thread_id,
                card_title,
                final_state,
            )
            .await
            {
                Ok(id) => id,
                Err(error) => {
                    for bot in outcome.queued {
                        plane.runs.enqueue_deps(log.deps, bot);
                    }
                    return Err(error.with_prelude(format!(
                        "already committed: Task {task_id} in Group {}; do not repeat it",
                        arguments.group
                    )));
                }
            };

            let mut result = json!({
                "task": task_id,
                "group": arguments.group,
                "thread": thread_id,
                "state": final_state,
                "card_message": card_message,
            });
            if let Some(title) = title {
                result["title"] = json!(title);
            }
            (result, outcome.queued)
        }
        SelfContainerCall::ListMyGroups => unreachable!("handled above"),
    };

    for bot in queued {
        plane.runs.enqueue_deps(log.deps, bot);
    }
    Ok(result)
}
