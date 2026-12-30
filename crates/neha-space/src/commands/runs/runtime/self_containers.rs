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

/// Refusal message returned when a Run may not list its readable containers.
pub(crate) const LIST_MY_GROUPS_GATE_REFUSAL: &str = "listing your Groups and Boards is available only in an attended 1:1 Chat or its owner's Schedule";

/// One readable container row `list_my_groups` returns.
struct ListedContainer {
    group: Id,
    kind: &'static str,
    name: String,
    description: Option<String>,
    my_role: GroupRole,
    archived: bool,
    is_shared: bool,
}

/// Returns why one Run may not use `create_board` / `create_group` /
/// `create_task` (or non-Primary `present_action`), or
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
    let list_include_archived = match &call {
        SelfContainerCall::ListMyGroups { include_archived } => Some(*include_archived),
        _ => None,
    };
    let (run_message, external_taint) = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if list_include_archived.is_some() {
            let allowed = state.runs.get(&log.run).is_some_and(|run| {
                neha_record::state::cross_container_read_allowed(
                    &state, log.bot, log.acting, log.chat, run,
                )
            });
            if !allowed {
                return Err(ApiError::forbidden(LIST_MY_GROUPS_GATE_REFUSAL));
            }
        } else if let Some(reason) =
            self_containers_gate_refusal(&state, log.bot, log.acting, log.chat, Some(log.run))
        {
            return Err(ApiError::forbidden(reason));
        }
        let message = state.runs.get(&log.run).map(|run| run.message);
        let tainted = neha_record::state::taint::run_external_tainted_hot(&state, log.run);
        (message, tainted)
    };

    if let Some(include_archived) = list_include_archived {
        let mut containers: Vec<ListedContainer> = {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let mut rows = Vec::new();
            for group in state.groups.values() {
                if !include_archived && group.archived {
                    continue;
                }
                let Some(my_role) = state.bot_container_role(group.id, log.bot) else {
                    continue;
                };
                if !my_role.includes(GroupRole::Read)
                    || !state
                        .container_role(group.id, log.acting)
                        .is_some_and(|role| role.includes(GroupRole::Read))
                {
                    continue;
                }
                rows.push(ListedContainer {
                    group: group.id,
                    kind: "group",
                    name: group.name.clone(),
                    description: group.description.clone(),
                    my_role,
                    archived: group.archived,
                    is_shared: state.is_shared_container(group.id),
                });
            }
            for board in state.boards.values() {
                if !board.standalone || (!include_archived && board.archived) {
                    continue;
                }
                let Some(my_role) = state.bot_container_role(board.board, log.bot) else {
                    continue;
                };
                if !my_role.includes(GroupRole::Read)
                    || !state
                        .container_role(board.board, log.acting)
                        .is_some_and(|role| role.includes(GroupRole::Read))
                {
                    continue;
                }
                rows.push(ListedContainer {
                    group: board.board,
                    kind: "board",
                    name: board.name.clone(),
                    description: board.description.clone(),
                    my_role,
                    archived: board.archived,
                    is_shared: state.is_shared_container(board.board),
                });
            }
            rows
        };
        containers.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.group.cmp(&right.group))
        });
        let truncated = containers.len() > 100;
        containers.truncate(100);
        let group_ids: Vec<Id> = containers.iter().map(|row| row.group).collect();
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
            .map(|row| {
                let mut item = json!({
                    "group": row.group,
                    "kind": row.kind,
                    "name": row.name,
                    "my_role": row.my_role,
                    "archived": row.archived,
                    "is_shared": row.is_shared,
                    "task_count": counts.get(&row.group).copied().unwrap_or(0),
                });
                if let Some(description) = row.description {
                    item["description"] = json!(description);
                }
                item
            })
            .collect();
        return Ok(json!({ "groups": listed, "truncated": truncated }));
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
