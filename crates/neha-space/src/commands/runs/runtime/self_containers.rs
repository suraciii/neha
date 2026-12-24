//! Private solo Board and Group creation for non-Primary Bots.
//!
//! In an owner's 1:1 attended Chat, a non-Primary Bot may upgrade the current
//! work into a private Board (owned by the acting User, with this Bot as sole
//! claimant/member) or a private Group (owned by the acting User, with this
//! Bot as sole Bot member). The offer check reads Hot state only; execution
//! re-verifies the gate under the management lock and fails closed.

use neha::id::Id;
use neha::surface::GroupCreate;
use neha_loop::tools::SelfContainerCall;
use neha_record::state::{State, StateRef};
use serde_json::{Value, json};

use crate::commands::plane::CommandPlane;
use crate::commands::{BoardCreateInput, CommandEnvelope};
use crate::error::ApiError;
use neha_bot::run::RunLog;

/// Refusal message returned when a Run does not meet the self-container gate.
pub(crate) const SELF_CONTAINER_GATE_REFUSAL: &str = "creating a private Board or Group from this Bot is available only to a non-Primary Bot in its owner's 1:1 attended Chat";

/// Returns why one Run may not use `create_board` / `create_group` (or
/// non-Primary `present_action`), or `None` when it may.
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

/// Executes one `create_board` or `create_group` call for an eligible
/// non-Primary Bot after rechecking its gate under the management lock.
pub(crate) async fn execute(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SelfContainerCall,
) -> Result<Value, ApiError> {
    let _management = plane.locks.management().await;
    {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(reason) =
            self_containers_gate_refusal(&state, log.bot, log.acting, log.chat, Some(log.run))
        {
            return Err(ApiError::forbidden(reason));
        }
    }

    let account = plane.acting_account(log.acting)?;
    let mut context = plane.context(action);
    context.management_held = true;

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
                    context: &context,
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
                let canvas_outcome = crate::commands::board_canvas_save(
                    CommandEnvelope {
                        context: &context,
                        account: &account,
                        command_id: canvas_cmd,
                        fingerprint: format!("self-board-canvas:{board_id}:{}", content.len()),
                    },
                    board_id,
                    0,
                    content,
                )
                .await?;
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
            let outcome = crate::commands::group_create(
                &context,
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
            (outcome.result, outcome.queued)
        }
    };

    for bot in queued {
        plane.runs.enqueue_deps(log.deps, bot);
    }
    Ok(result)
}
