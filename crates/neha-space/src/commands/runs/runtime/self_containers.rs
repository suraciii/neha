//! Private solo Board and Group creation for non-Primary Bots.
//!
//! In an owner's 1:1 attended Chat, a non-Primary Bot may upgrade the current
//! work into a private Board (owned by the acting User, with this Bot as sole
//! claimant/member) or a private Group (owned by the acting User, with this
//! Bot as sole Bot member). The offer check reads Hot state only; execution
//! re-verifies the gate under the management lock and fails closed, then hands
//! the command assembly to the shared management orchestration.

use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, GroupRole, TASK_CARD_KIND, TaskCardReference, TaskState,
};
use neha_loop::tools::SelfContainerCall;
use neha_record::state::{State, StateAccess, StateRef};
use serde_json::{Value, json};

use crate::commands::plane::CommandPlane;
use crate::commands::{append, json_error, store_error};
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

    crate::commands::management::serve_self_container(
        plane,
        log,
        action,
        call,
        run_message,
        external_taint,
        management,
    )
    .await
}
