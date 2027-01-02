//! Space management Bot tools backed by the real command handlers.

use neha::entity_ref::{MAX_ENTITY_TITLE_CHARS, sanitize_display_text};
use neha::id::Id;
use neha::record::{
    ACTION_CARD_KIND, ActionCardInput, ActionTarget, ApprovalReason, Author, BoardOpen, CardData,
    GroupPrincipal, INVITATION_CARD_KIND, InvitationCardReference, McpScope, RunStatus,
    SettingsSection, SkillLibrary, TaskState,
};
use neha::surface::{
    BotCreate, BotUpdate, ComputerSshCreate, ComputerSshProbe, GroupCreate, GroupUpdate, PageView,
};
use neha_loop::tools::{
    AddComputerArguments, AddSshComputerArguments, BoardCanvasMode, BoardCanvasWriteArguments,
    CreateBoardArguments, CreateInvitationArguments, ReadBoardArguments, ReadContextArguments,
    SPACE_ADD_SSH_COMPUTER, SelfContainerCall, SpaceManagementCall, is_space_management_read,
};
use serde_json::{Value, json};

use crate::commands::bot_capabilities::{
    BotCapabilities, PreparedCapabilities, prepare_capabilities, replay_capability_action,
};
use crate::commands::bot_ports::planned_digest;
use crate::commands::mcp_discovery::mcp_connected;
use crate::commands::plane::CommandPlane;
use crate::config::DeploymentMode;
use crate::error::ApiError;
use neha_bot::ports::BotLinksPort as _;
use neha_bot::run::RunLog;
use neha_bot::run::management_call::tool_fingerprint;
use neha_bot::run::ssh_plan::{SshCreateTarget, ssh_create_target};
use neha_record::conversation::drafts::MessageDraft;
use neha_record::locks::LockGuard;
use neha_record::state::{HasGrants, MessageView, State, StateAccess, TaskView};
use neha_space_api::responses::BoardLibraryResult;

use super::CommandContext;
use super::board::{BotTaskOrigin, task_create_from_bot};
use super::plugins::mcp_url as mcp_url_plugin;
use crate::commands::viewed_computer;

/// Reads the provenance one Bot Run passes to a Task it creates.
///
/// The source Message is the Run's own Thread root only when the record proves
/// its author is the acting User; a Bot-written anchor or synthetic
/// Automation Message never becomes a trusted Task origin. The external taint
/// is the Run's current Hot taint level.
async fn task_origin_for_run(
    plane: &CommandPlane,
    log: &RunLog<'_>,
) -> Result<BotTaskOrigin, ApiError> {
    let (message, chat, external_taint) = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let external_taint = neha_record::state::taint::run_external_tainted_hot(&state, log.run);
        match state.runs.get(&log.run) {
            Some(run) => (Some(run.message), Some(run.chat), external_taint),
            None => (None, None, external_taint),
        }
    };
    let origin_message = match (message, chat) {
        (Some(message), Some(chat)) => match log
            .store()
            .reader()
            .message_by_id(message)
            .await
            .map_err(crate::commands::store_error)?
        {
            Some(view)
                if view.chat == chat && view.author == neha::record::Author::User(log.acting) =>
            {
                Some(message)
            }
            _ => None,
        },
        _ => None,
    };
    Ok(BotTaskOrigin {
        bot: log.bot,
        origin_message,
        external_taint,
        source_chat: Some(log.chat),
        require_unshared_target: false,
    })
}

/// Serves one management call after rechecking the Run's current authority.
///
/// A write holds the management lock from the check to its last event. Taking
/// the capability away takes the same lock, so a write that passed the check
/// under the old answer cannot land after the new one.
pub(crate) async fn tool(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SpaceManagementCall,
) -> Result<Value, ApiError> {
    serve(plane, log, action, call)
        .await
        .map_err(sanitise_management_error)
}

/// Serves the call, after which the boundary hides names a handler refused.
async fn serve(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SpaceManagementCall,
) -> Result<Value, ApiError> {
    if is_space_management_read(call.name()) {
        return read(plane, log, action, call).await;
    }
    // The SSH Computer tool probes its host (without and with the credential)
    // and resolves egress before it takes a global lock. Its final authority,
    // approval, Vault, and append checks run under the locks in
    // `serve_add_ssh_computer`.
    if matches!(&call, SpaceManagementCall::AddSshComputer(_)) {
        let SpaceManagementCall::AddSshComputer(arguments) = call else {
            unreachable!("the SSH Computer arm was matched above");
        };
        return serve_add_ssh_computer(plane, log, action, arguments).await;
    }
    if is_capability_bot_call(&call) {
        return serve_bot_capabilities(plane, log, action, call).await;
    }
    let management = plane.locks.management().await;
    check_authority(log)?;
    let command = Id::from_deterministic(0, &[b"space-tool", action.as_uuid().as_bytes()]);
    let fingerprint = tool_fingerprint(&call);
    let account = plane.acting_account(log.acting)?;
    let mut context = plane.dispatch_context(action);
    // The handler is called under the lock this tool already holds, so the
    // hold moves into the context instead of a flag claiming it.
    context.hold_management(management);
    let call_for_steps = call.clone();
    let (result, queued) = match call {
        SpaceManagementCall::CreateBot(arguments) => {
            let outcome = crate::commands::bots::bot_create(
                &context.bots_env(),
                &account,
                command,
                fingerprint,
                BotCreate {
                    name: arguments.name,
                    description: arguments.description,
                    computer: arguments.computer,
                    thinking: arguments.thinking,
                    model: arguments.model,
                    picture: None,
                    instructions: arguments.instructions,
                },
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::UpdateBot(arguments) => {
            let outcome = crate::commands::bots::bot_update(
                &context.bots_env(),
                &account,
                command,
                fingerprint,
                BotUpdate {
                    name: arguments.name,
                    description: arguments.description,
                    clear_description: arguments.clear_description,
                    model: arguments.model,
                    thinking: arguments.thinking,
                    instructions: arguments.instructions,
                    clear_instructions: arguments.clear_instructions,
                    ..empty_bot_update(arguments.bot)
                },
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::DeleteBot { bot } => {
            if bot == log.bot {
                return Err(ApiError::invalid_argument(
                    "a Bot cannot delete the Bot running this call",
                ));
            }
            let outcome = crate::commands::bots::bot_delete(
                &context.bots_env(),
                &account,
                command,
                fingerprint,
                bot,
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::CreateGroup(_)
        | SpaceManagementCall::UpdateGroup(_)
        | SpaceManagementCall::CreateBoard(_)
        | SpaceManagementCall::UpdateBoard(_)
        | SpaceManagementCall::RouteToBoard(_) => {
            let task_origin = task_origin_for_run(plane, log).await?;
            let (mut result, queued) = run_composed(
                &context,
                &account,
                action,
                &fingerprint,
                &call_for_steps,
                task_origin,
            )
            .await;
            if let (Ok(value), SpaceManagementCall::RouteToBoard(route)) =
                (&mut result, &call_for_steps)
                && let Some(task_args) = &route.task
                && context.state().read().is_ok_and(|state| {
                    state.container_kind(log.chat) == Some(neha_record::state::ContainerKind::Chat)
                })
                && let Some(task_id) = value
                    .get("task")
                    .and_then(Value::as_str)
                    .and_then(|raw| raw.parse::<Id>().ok())
                && let Some(thread_id) = value
                    .get("message")
                    .and_then(Value::as_str)
                    .and_then(|raw| raw.parse::<Id>().ok())
            {
                let final_state: neha::record::TaskState = value
                    .get("state")
                    .cloned()
                    .and_then(|raw| serde_json::from_value(raw).ok())
                    .unwrap_or(neha::record::TaskState::Ready);
                let card_title = neha::record::fallback_task_card_title(
                    task_args.title.as_deref(),
                    &task_args.text,
                );
                match Box::pin(super::runs::self_containers::post_task_ref_card(
                    context.core(),
                    log,
                    b"space-route-task-card",
                    action,
                    task_id,
                    route.board,
                    thread_id,
                    card_title,
                    final_state,
                ))
                .await
                {
                    Ok(card_message) => {
                        if let Some(object) = value.as_object_mut() {
                            object.insert("card_message".to_owned(), json!(card_message));
                        }
                    }
                    Err(error) => {
                        result = Err(sanitise_management_error(error).with_prelude(format!(
                            "already committed: Task {task_id}; do not repeat it"
                        )));
                    }
                }
            }
            let result = record_composed(plane, log, command, &fingerprint, result).await;
            (result, queued)
        }
        SpaceManagementCall::AddGroupMember(arguments) => {
            let outcome = crate::commands::group_member_add(
                &context.chats_env(),
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.member,
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::RemoveGroupMember(arguments) => {
            let outcome = crate::commands::group_member_remove(
                &context.chats_env(),
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.member,
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::SetGroupGrant(arguments) => {
            let outcome = crate::commands::group_grant_set(
                &context.chats_env(),
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.principal,
                arguments.role,
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::RevokeGroupGrant(arguments) => {
            let outcome = crate::commands::group_grant_revoke(
                &context.chats_env(),
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.principal,
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::SubscribeGroupBot(arguments) => {
            let outcome = crate::commands::group_bot_subscribe(
                &context.chats_env(),
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.bot,
                arguments.subscription,
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::AddComputer(_) => {
            let (result, queued) = run_add_computer(
                &context,
                &account,
                log.bot,
                action,
                &fingerprint,
                &call_for_steps,
            )
            .await;
            let result = record_composed(plane, log, command, &fingerprint, result).await;
            (result, queued)
        }
        SpaceManagementCall::InstallMcpUrl(_) => unreachable!("handled as a Bot capability"),
        SpaceManagementCall::AddSshComputer(_) => {
            return Err(ApiError::internal(
                "an SSH Computer call bypassed its pre-lock probe",
            ));
        }
        SpaceManagementCall::GrantComputer(arguments) => {
            let outcome = crate::commands::computers::computer_grant_add(
                &context.computers_env(),
                &account,
                command,
                fingerprint,
                arguments.computer,
                arguments.bot,
                false,
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::UngrantComputer(arguments) => {
            let outcome = crate::commands::computers::computer_grant_remove(
                &context.computers_env(),
                &account,
                command,
                fingerprint,
                arguments.computer,
                arguments.bot,
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::MoveBot(arguments) => {
            let outcome = crate::commands::bots::bot_move(
                &context.bots_env(),
                &account,
                command,
                fingerprint,
                arguments.bot,
                arguments.computer,
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::DeleteBoard { board } => {
            // A management tool only names a Board the acting User can read;
            // an existing but unreadable Board and a missing one both read as
            // missing, so the tool never confirms a Board it cannot see.
            {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                if state.reads_board(board, log.acting).is_none() {
                    return Err(ApiError::not_found("no such Board"));
                }
            }
            // One handler call, recorded under the action's own command: a
            // lost finish recovers without a second delete.
            let outcome = crate::commands::board_delete(
                &context.board_env(),
                &account,
                command,
                fingerprint,
                board,
            )
            .await?;
            (Ok(outcome.result), outcome.queued)
        }
        SpaceManagementCall::CreateInvitation(arguments) => {
            let result =
                serve_create_invite(plane, log, action, command, &fingerprint, arguments).await?;
            (Ok(result), Vec::new())
        }
        SpaceManagementCall::UpdateComputer(arguments) => {
            // Only the acting User's own Local Computer: another User's
            // machine reads as absent before any card or dispatch, and the
            // dispatch itself refuses everything else with its own reason.
            let owned = log
                .state()
                .read()
                .map(|state| {
                    state
                        .computers
                        .get(&arguments.computer)
                        .is_some_and(|computer| {
                            computer.owner == log.acting && computer.kind == "local"
                        })
                })
                .unwrap_or(false);
            if !owned {
                return Err(ApiError::not_found("no such Computer"));
            }
            let outcome = crate::commands::computers::computer_apply_update(
                &context.computers_env(),
                &account,
                arguments.computer,
            )
            .await?;
            // The update is on its way; following it holds no lock a Bot or
            // another management write needs.
            context.release_management();
            let followed =
                crate::commands::computers::watch_update(context.links(), arguments.computer).await;
            let view = outcome.result;
            let name = view["name"].as_str().unwrap_or("the Computer").to_owned();
            let detail = |detail: Option<String>| {
                detail
                    .map(|detail| format!(": {detail}"))
                    .unwrap_or_default()
            };
            let result = match followed {
                Some(crate::commands::computers::UpdateOutcome::Succeeded) => json!({
                    "computer": view,
                    "update": "succeeded",
                    "message": format!(
                        "Neha on {name} was updated and reconnected on the new version."
                    ),
                }),
                Some(crate::commands::computers::UpdateOutcome::RolledBack(reason)) => json!({
                    "computer": view,
                    "update": "rolled_back",
                    "message": format!(
                        "Neha on {name} failed to start after the update and the previous version was restored{}",
                        detail(reason)
                    ),
                }),
                Some(crate::commands::computers::UpdateOutcome::Failed(reason)) => json!({
                    "computer": view,
                    "update": "failed",
                    "message": format!("The update of {name} did not finish{}", detail(reason)),
                }),
                Some(crate::commands::computers::UpdateOutcome::HandedOff(_reason)) => json!({
                    "computer": view,
                    "update": "desktop_handoff",
                    "message": format!(
                        "The Desktop app on {name} is an older build, so this update only pre-downloads there. On that computer, choose Restart to Update from the menu bar or tray to finish this upgrade; future remote updates will then finish automatically."
                    ),
                }),
                None => {
                    in_progress_update_receipt(view, &name, context.links(), arguments.computer)
                }
            };
            (Ok(result), Vec::new())
        }
        SpaceManagementCall::ListBots
        | SpaceManagementCall::ListComputers
        | SpaceManagementCall::ListGroups
        | SpaceManagementCall::ListBoards
        | SpaceManagementCall::ReadBoard(_)
        | SpaceManagementCall::ReadContext(_)
        | SpaceManagementCall::ListCapabilities
        | SpaceManagementCall::Info
        | SpaceManagementCall::AttentionSummary => {
            return Err(ApiError::internal(
                "a read call reached the write dispatcher",
            ));
        }
        SpaceManagementCall::ListMembers => {
            return Err(ApiError::internal(
                "a read call reached the write dispatcher",
            ));
        }
    };
    // The caller wakes every queue a handler scheduled, whether the write
    // finished or a later step failed after earlier ones committed.
    for bot in queued {
        plane.runs.enqueue_deps(log.deps, bot);
    }
    result
}

/// Builds the in-progress receipt a Bot reads when the watch window closes.
///
/// The live stage, percentage, target and detail come from the Space's tracked
/// update so the Bot reports what the Computer actually reached instead of
/// guessing.
fn in_progress_update_receipt(
    view: Value,
    name: &str,
    links: &crate::computer_link::ComputerLinks,
    computer: Id,
) -> Value {
    let tracked = links.tracked_update(computer);
    let (stage, progress_pct, target_version, detail) = match tracked {
        Some(tracked) => (
            serde_json::to_value(tracked.progress.stage).unwrap_or(Value::Null),
            tracked.progress.progress_pct,
            Some(tracked.target_version),
            tracked.progress.message,
        ),
        None => (Value::Null, None, None, None),
    };
    json!({
        "computer": view,
        "update": "in_progress",
        "message": format!(
            "The update of {name} started and is still running in the background; it restarts and reconnects on its own. Check the Computer again later."
        ),
        "stage": stage,
        "progress_pct": progress_pct,
        "target_version": target_version,
        "detail": detail,
    })
}

/// Returns the identifier of one step inside a multi-step management write.
///
/// The action's own command records the composite answer; each step names a
/// place inside it, so a replay after a restart rewrites nothing.
fn step_command(action: Id, label: &str) -> Id {
    Id::from_deterministic(
        0,
        &[b"space-tool", action.as_uuid().as_bytes(), label.as_bytes()],
    )
}

/// Builds the envelope one step of a management write runs with.
fn envelope<'a>(
    context: &'a crate::commands::BoardEnv<'a>,
    account: &'a crate::identity::Account,
    command: Id,
    fingerprint: &str,
) -> crate::commands::CommandEnvelope<'a, &'a crate::commands::BoardEnv<'a>> {
    crate::commands::CommandEnvelope {
        context,
        account,
        command_id: command,
        fingerprint: fingerprint.to_owned(),
    }
}

/// Records the answer of a multi-step management write under its action.
async fn record_composite(
    plane: &CommandPlane,
    acting: Id,
    command: Id,
    fingerprint: &str,
    result: &Value,
) -> Result<(), ApiError> {
    plane
        .store
        .record_command_result(command, fingerprint, acting, result.clone())
        .await
        .map_err(crate::commands::store_error)
}

/// One step of a composed Board or Group write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoardStep {
    CreateGroup,
    GroupCanvas,
    GroupFields,
    GroupArchive,
    Create,
    Canvas,
    Task(usize),
    Fields,
    Grant(usize),
    Revoke(usize),
    Archive,
    RouteCanvas,
    RouteTask,
}

impl BoardStep {
    /// Returns the deterministic label this step's command uses.
    fn label(self) -> String {
        match self {
            Self::CreateGroup => "group-create".to_owned(),
            Self::GroupCanvas => "group-canvas".to_owned(),
            Self::GroupFields => "group-update".to_owned(),
            Self::GroupArchive => "group-archive".to_owned(),
            Self::Create => "create".to_owned(),
            Self::Canvas => "canvas".to_owned(),
            Self::Task(index) => format!("task-{index}"),
            Self::Fields => "update".to_owned(),
            Self::Grant(index) => format!("grant-{index}"),
            Self::Revoke(index) => format!("revoke-{index}"),
            Self::Archive => "archive".to_owned(),
            Self::RouteCanvas => "canvas".to_owned(),
            Self::RouteTask => "task".to_owned(),
        }
    }

    /// Returns what this step committed, for a partial-failure message.
    fn committed(self, call: &SpaceManagementCall, result: &Value) -> String {
        match self {
            Self::CreateGroup => format!("Group {}", result["group"]),
            Self::GroupCanvas => "the Group Canvas".to_owned(),
            Self::GroupFields => "the Group fields".to_owned(),
            Self::GroupArchive => match call {
                SpaceManagementCall::UpdateGroup(arguments) => match arguments.archived {
                    Some(true) => "the Group archive state (archived)".to_owned(),
                    Some(false) => "the Group archive state (restored)".to_owned(),
                    None => "the Group archive state".to_owned(),
                },
                _ => "the Group archive state".to_owned(),
            },
            Self::Create => format!("Board {}", result["board"]),
            Self::Canvas => "the Board Canvas".to_owned(),
            Self::Task(_) | Self::RouteTask => format!("Task {}", result["task"]),
            Self::Fields => "the Board fields".to_owned(),
            Self::Grant(index) => match call {
                SpaceManagementCall::UpdateBoard(arguments) => {
                    let grant = &arguments.grants[index];
                    format!(
                        "a Board Grant to {} as {}",
                        principal_tag(grant.principal),
                        role_tag(grant.role)
                    )
                }
                _ => "a Board Grant".to_owned(),
            },
            Self::Revoke(index) => match call {
                SpaceManagementCall::UpdateBoard(arguments) => format!(
                    "the revoked Board Grant of {}",
                    principal_tag(arguments.revoke_grants[index])
                ),
                _ => "a revoked Board Grant".to_owned(),
            },
            Self::Archive => match call {
                SpaceManagementCall::UpdateBoard(arguments) => match arguments.archived {
                    Some(true) => "the Board archive state (archived)".to_owned(),
                    Some(false) => "the Board archive state (restored)".to_owned(),
                    None => "the Board archive state".to_owned(),
                },
                _ => "the Board archive state".to_owned(),
            },
            Self::RouteCanvas => "the Board Canvas".to_owned(),
        }
    }
}

/// Returns the ordered steps one composed Board or Group write runs.
fn board_steps(call: &SpaceManagementCall) -> Option<Vec<BoardStep>> {
    match call {
        SpaceManagementCall::CreateGroup(arguments) => {
            let mut steps = vec![BoardStep::CreateGroup];
            if arguments
                .canvas
                .as_deref()
                .is_some_and(|content| !content.is_empty())
            {
                steps.push(BoardStep::GroupCanvas);
            }
            Some(steps)
        }
        SpaceManagementCall::UpdateGroup(arguments) => {
            let mut steps = Vec::new();
            // Restore an archived Group before editing its fields, because
            // `group_update` rejects writes while archived; archive after
            // applying field updates.
            if arguments.archived == Some(false) {
                steps.push(BoardStep::GroupArchive);
            }
            if arguments.name.is_some()
                || arguments.description.is_some()
                || arguments.clear_description
            {
                steps.push(BoardStep::GroupFields);
            }
            if arguments.archived == Some(true) {
                steps.push(BoardStep::GroupArchive);
            }
            Some(steps)
        }
        SpaceManagementCall::CreateBoard(arguments) => {
            let mut steps = vec![BoardStep::Create];
            if arguments.canvas.is_some() {
                steps.push(BoardStep::Canvas);
            }
            steps.extend((0..arguments.tasks.len()).map(BoardStep::Task));
            Some(steps)
        }
        SpaceManagementCall::UpdateBoard(arguments) => {
            let mut steps = Vec::new();
            // Grant Bots before updating fields so adding a Bot and setting it
            // as a claimant in one call succeeds.
            steps.extend((0..arguments.grants.len()).map(BoardStep::Grant));
            if arguments.name.is_some()
                || arguments.description.is_some()
                || arguments.clear_description
                || arguments.claimants.is_some()
                || arguments.tags.is_some()
            {
                steps.push(BoardStep::Fields);
            }
            steps.extend((0..arguments.revoke_grants.len()).map(BoardStep::Revoke));
            if arguments.archived.is_some() {
                steps.push(BoardStep::Archive);
            }
            Some(steps)
        }
        SpaceManagementCall::RouteToBoard(arguments) => Some(vec![if arguments.canvas.is_some() {
            BoardStep::RouteCanvas
        } else {
            BoardStep::RouteTask
        }]),
        _ => None,
    }
}

/// Returns the Board or Group a composed write starts from; a create makes one.
fn board_of(call: &SpaceManagementCall) -> Option<Id> {
    match call {
        SpaceManagementCall::UpdateGroup(arguments) => Some(arguments.group),
        SpaceManagementCall::UpdateBoard(arguments) => Some(arguments.board),
        SpaceManagementCall::RouteToBoard(arguments) => Some(arguments.board),
        _ => None,
    }
}

/// Returns the Bots a created Board starts with: its Bots and claimants.
fn board_members(arguments: &CreateBoardArguments) -> Vec<Id> {
    let mut members = arguments.bots.clone();
    for claimant in &arguments.claimants {
        if !members.contains(claimant) {
            members.push(*claimant);
        }
    }
    members
}

/// Names a principal by its kind and identifier for a refusal.
fn principal_tag(principal: GroupPrincipal) -> String {
    match principal {
        GroupPrincipal::User { id } => format!("User {id}"),
        GroupPrincipal::Bot { id } => format!("Bot {id}"),
        GroupPrincipal::Everyone => "Everyone".to_owned(),
    }
}

/// Returns a Group role's wire name.
fn role_tag(role: neha::record::GroupRole) -> &'static str {
    match role {
        neha::record::GroupRole::Read => "read",
        neha::record::GroupRole::Post => "post",
        neha::record::GroupRole::Manage => "manage",
    }
}

/// Returns the final answer of a composed write from its step results.
fn board_composite(call: &SpaceManagementCall, results: &[Value]) -> Value {
    match call {
        SpaceManagementCall::CreateGroup(arguments) => {
            let mut answer = results.first().cloned().unwrap_or_else(|| json!({}));
            let canvas_saved = arguments
                .canvas
                .as_deref()
                .is_some_and(|content| !content.is_empty())
                && results.len() > 1;
            if let Some(object) = answer.as_object_mut()
                && canvas_saved
            {
                object.insert("canvas_saved".to_owned(), json!(true));
            }
            answer
        }
        SpaceManagementCall::UpdateGroup(arguments) => {
            let mut changed = Vec::new();
            if arguments.name.is_some()
                || arguments.description.is_some()
                || arguments.clear_description
            {
                changed.push("fields");
            }
            if arguments.archived.is_some() {
                changed.push("archived");
            }
            json!({
                "group": arguments.group,
                "changed": changed,
                "archived": arguments.archived,
            })
        }
        SpaceManagementCall::CreateBoard(arguments) => {
            let board = results
                .first()
                .map(|result| result["board"].clone())
                .unwrap_or(Value::Null);
            let mut index = 1;
            let canvas = if arguments.canvas.is_some() {
                let result = &results[index];
                index += 1;
                json!({"revision": result["revision"]})
            } else {
                Value::Null
            };
            let mut tasks = Vec::new();
            for _ in &arguments.tasks {
                let result = &results[index];
                index += 1;
                tasks.push(json!({
                    "task": result["task"],
                    "message": result["message"],
                    "state": result["state"],
                }));
            }
            json!({
                "board": board,
                "name": arguments.name,
                "archived": false,
                "claimants": arguments.claimants,
                "canvas": canvas,
                "tasks": tasks,
            })
        }
        SpaceManagementCall::UpdateBoard(arguments) => {
            let mut changed = Vec::new();
            if arguments.name.is_some()
                || arguments.description.is_some()
                || arguments.clear_description
                || arguments.claimants.is_some()
                || arguments.tags.is_some()
            {
                changed.push("fields");
            }
            if !arguments.grants.is_empty() || !arguments.revoke_grants.is_empty() {
                changed.push("grants");
            }
            if arguments.archived.is_some() {
                changed.push("archived");
            }
            changed.sort_unstable();
            changed.dedup();
            json!({
                "board": arguments.board,
                "changed": changed,
                "archived": arguments.archived,
            })
        }
        SpaceManagementCall::RouteToBoard(arguments) => {
            match (&arguments.canvas, results.first()) {
                (Some(_), Some(result)) => json!({
                    "board": arguments.board,
                    "canvas": {"revision": result["revision"]},
                }),
                (None, Some(result)) => json!({
                    "board": arguments.board,
                    "task": result["task"],
                    "message": result["message"],
                    "state": result["state"],
                }),
                (_, None) => json!({"board": arguments.board}),
            }
        }
        _ => Value::Null,
    }
}

/// Refuses the cross-step failures a write can see before it starts.
///
/// A later step that fails still reports what committed, but an initial Task
/// that names no Board Bot and a Grant the record would refuse are knowable
/// first, so they never leave a half-built Board behind.
fn precheck_composed(
    context: &crate::commands::CommandContext<'_>,
    acting: Id,
    call: &SpaceManagementCall,
) -> Result<(), ApiError> {
    validate_composed_description(call)?;
    match call {
        SpaceManagementCall::CreateBoard(arguments) => {
            let members = board_members(arguments);
            for (index, task) in arguments.tasks.iter().enumerate() {
                if let Some(assignee) = task.assignee
                    && !members.contains(&assignee)
                {
                    return Err(ApiError::invalid_argument(format!(
                        "Task {} names a Bot that is not one of this Board's Bots or claimants; add it to bots or claimants in the same create",
                        index + 1
                    )));
                }
            }
            Ok(())
        }
        SpaceManagementCall::RouteToBoard(arguments) => {
            let state = context
                .state()
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            match state.container_kind(arguments.board) {
                Some(neha_record::state::ContainerKind::Board)
                    if state.reads_board(arguments.board, acting).is_some() =>
                {
                    Ok(())
                }
                Some(neha_record::state::ContainerKind::Group)
                    if state.groups.get(&arguments.board).is_some_and(|group| {
                        !group.archived && group.grants().can_post(acting)
                    }) =>
                {
                    Ok(())
                }
                _ => Err(ApiError::not_found("no such Board or Group")),
            }
        }
        SpaceManagementCall::UpdateBoard(arguments) => {
            let state = context
                .state()
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let view = state
                .reads_board(arguments.board, acting)
                .ok_or_else(|| ApiError::not_found("no such Board"))?;
            if !view.grants().can_manage(acting) {
                return Err(ApiError::forbidden(
                    "only a Board manager may change the Board",
                ));
            }
            for grant in &arguments.grants {
                if grant.principal == (GroupPrincipal::User { id: view.owner }) {
                    return Err(ApiError::invalid_argument(
                        "the Board Owner's role is implicit",
                    ));
                }
                neha::record::BoardGrantSet {
                    board: arguments.board,
                    principal: grant.principal,
                    role: grant.role,
                }
                .validate()
                .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
            }
            for principal in &arguments.revoke_grants {
                let held = match principal.as_member() {
                    Some(member) => view.members.iter().any(|grant| grant.member == member),
                    None => view.everyone.is_some(),
                };
                if !held {
                    return Err(ApiError::invalid_argument(
                        "the principal holds no Board Grant",
                    ));
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Rejects an invalid description before a composed Board write starts.
///
/// `validate_management_call` already refuses it before the approval card;
/// this second gate keeps a replayed or directly constructed call from
/// committing a Grant step before the failing description field.
fn validate_composed_description(call: &SpaceManagementCall) -> Result<(), ApiError> {
    let (description, clear) = match call {
        SpaceManagementCall::CreateBot(arguments) => (arguments.description.as_deref(), false),
        SpaceManagementCall::UpdateBot(arguments) => (
            arguments.description.as_deref(),
            arguments.clear_description,
        ),
        SpaceManagementCall::CreateGroup(arguments) => (arguments.description.as_deref(), false),
        SpaceManagementCall::UpdateGroup(arguments) => (
            arguments.description.as_deref(),
            arguments.clear_description,
        ),
        SpaceManagementCall::CreateBoard(arguments) => (arguments.description.as_deref(), false),
        SpaceManagementCall::UpdateBoard(arguments) => (
            arguments.description.as_deref(),
            arguments.clear_description,
        ),
        _ => return Ok(()),
    };
    if description.is_none() && !clear {
        return Ok(());
    }
    neha::record::validate_description(description.map(str::trim), clear)
        .map_err(|error| ApiError::invalid_argument(error.to_string()))
}

/// Runs one step of a composed Board write through the real Board handler.
#[allow(clippy::too_many_arguments)]
async fn run_board_step(
    context: &crate::commands::CommandContext<'_>,
    account: &crate::identity::Account,
    action: Id,
    fingerprint: &str,
    call: &SpaceManagementCall,
    board: Option<Id>,
    step: BoardStep,
    task_origin: BotTaskOrigin,
) -> Result<crate::commands::Outcome, ApiError> {
    let command = step_command(action, &step.label());
    match (call, step) {
        (SpaceManagementCall::CreateGroup(arguments), BoardStep::CreateGroup) => {
            crate::commands::group_create(
                &context.chats_env(),
                account,
                command,
                fingerprint.to_owned(),
                GroupCreate {
                    name: arguments.name.clone(),
                    description: arguments.description.clone(),
                    users: arguments.users.clone(),
                    bots: arguments.bots.clone(),
                    public: arguments.public,
                },
            )
            .await
        }
        (SpaceManagementCall::CreateGroup(arguments), BoardStep::GroupCanvas) => {
            let group = board.ok_or_else(|| ApiError::internal("the created Group is missing"))?;
            let content = arguments.canvas.clone().unwrap_or_default();
            Box::pin(crate::commands::group_canvas_save(
                &context.chats_env(),
                account,
                command,
                fingerprint.to_owned(),
                group,
                0,
                content,
            ))
            .await
        }
        (SpaceManagementCall::UpdateGroup(arguments), BoardStep::GroupFields) => {
            crate::commands::group_update(
                &context.chats_env(),
                account,
                command,
                fingerprint.to_owned(),
                GroupUpdate {
                    group: arguments.group,
                    name: arguments.name.clone(),
                    description: arguments.description.clone(),
                    clear_description: arguments.clear_description,
                },
            )
            .await
        }
        (SpaceManagementCall::UpdateGroup(arguments), BoardStep::GroupArchive) => {
            let archived = arguments
                .archived
                .ok_or_else(|| ApiError::internal("the Group archive step has no state"))?;
            crate::commands::group_archive(
                &context.chats_env(),
                account,
                command,
                fingerprint.to_owned(),
                arguments.group,
                archived,
            )
            .await
        }
        (SpaceManagementCall::CreateBoard(arguments), BoardStep::Create) => {
            crate::commands::board_create(
                envelope(&context.board_env(), account, command, fingerprint),
                crate::commands::BoardCreateInput {
                    name: arguments.name.clone(),
                    description: arguments.description.clone(),
                    users: arguments.users.clone(),
                    bots: board_members(arguments),
                    claimants: arguments.claimants.clone(),
                    tags: arguments.tags.clone(),
                    public: arguments.public,
                },
            )
            .await
        }
        (SpaceManagementCall::CreateBoard(arguments), BoardStep::Canvas) => {
            let board = board.ok_or_else(|| ApiError::internal("the created Board is missing"))?;
            let content = arguments.canvas.clone().unwrap_or_default();
            crate::commands::board_canvas_save(
                envelope(&context.board_env(), account, command, fingerprint),
                board,
                0,
                content,
            )
            .await
        }
        (SpaceManagementCall::CreateBoard(arguments), BoardStep::Task(index)) => {
            let board = board.ok_or_else(|| ApiError::internal("the created Board is missing"))?;
            let task = &arguments.tasks[index];
            task_create_from_bot(
                envelope(&context.board_env(), account, command, fingerprint),
                board,
                task.text.clone(),
                task.assignee,
                task.tags.clone(),
                task.needs.clone(),
                crate::commands::TaskCreateOptions {
                    title: task.title.clone(),
                    state: task.state,
                    start_run: task.start_run,
                    file_ids: task.file_ids.clone(),
                    source_chat: None,
                },
                task_origin,
            )
            .await
        }
        (SpaceManagementCall::UpdateBoard(arguments), BoardStep::Fields) => {
            crate::commands::board_update(
                envelope(&context.board_env(), account, command, fingerprint),
                arguments.board,
                arguments.name.clone(),
                arguments.claimants.clone(),
                arguments.tags.clone(),
                arguments.description.clone(),
                arguments.clear_description,
            )
            .await
        }
        (SpaceManagementCall::UpdateBoard(arguments), BoardStep::Grant(index)) => {
            let grant = &arguments.grants[index];
            crate::commands::board_grant(
                envelope(&context.board_env(), account, command, fingerprint),
                arguments.board,
                grant.principal,
                Some(grant.role),
            )
            .await
        }
        (SpaceManagementCall::UpdateBoard(arguments), BoardStep::Revoke(index)) => {
            crate::commands::board_grant(
                envelope(&context.board_env(), account, command, fingerprint),
                arguments.board,
                arguments.revoke_grants[index],
                None,
            )
            .await
        }
        (SpaceManagementCall::UpdateBoard(arguments), BoardStep::Archive) => {
            let archived = arguments
                .archived
                .ok_or_else(|| ApiError::internal("the archive step has no state"))?;
            crate::commands::board_archive(
                envelope(&context.board_env(), account, command, fingerprint),
                arguments.board,
                archived,
            )
            .await
        }
        (SpaceManagementCall::RouteToBoard(arguments), BoardStep::RouteCanvas) => {
            let canvas = arguments
                .canvas
                .as_ref()
                .ok_or_else(|| ApiError::internal("the Canvas step has no document"))?;
            route_canvas(
                context,
                account,
                arguments.board,
                command,
                fingerprint,
                canvas,
            )
            .await
        }
        (SpaceManagementCall::RouteToBoard(arguments), BoardStep::RouteTask) => {
            let task = arguments
                .task
                .as_ref()
                .ok_or_else(|| ApiError::internal("the Task step has no Task"))?;
            task_create_from_bot(
                envelope(&context.board_env(), account, command, fingerprint),
                arguments.board,
                task.text.clone(),
                task.assignee,
                task.tags.clone(),
                task.needs.clone(),
                crate::commands::TaskCreateOptions {
                    title: task.title.clone(),
                    state: task.state,
                    start_run: task.start_run,
                    file_ids: task.file_ids.clone(),
                    source_chat: None,
                },
                task_origin,
            )
            .await
        }
        _ => Err(ApiError::internal("a Board step does not match its call")),
    }
}

/// Runs every step of one composed Board write.
///
/// A later failure still wakes the queues the committed steps started and says
/// what already landed, so a retry never builds a second Board.
async fn run_composed(
    context: &crate::commands::CommandContext<'_>,
    account: &crate::identity::Account,
    action: Id,
    fingerprint: &str,
    call: &SpaceManagementCall,
    task_origin: BotTaskOrigin,
) -> (Result<Value, ApiError>, Vec<Id>) {
    let Some(steps) = board_steps(call) else {
        return (
            Err(ApiError::internal(
                "a read call reached the composed writer",
            )),
            Vec::new(),
        );
    };
    if let Err(error) = precheck_composed(context, account.id, call) {
        return (Err(error), Vec::new());
    }
    let mut board = board_of(call);
    let mut queued = Vec::new();
    let mut results = Vec::new();
    let mut committed = Vec::new();
    for step in steps {
        let outcome = run_board_step(
            context,
            account,
            action,
            fingerprint,
            call,
            board,
            step,
            task_origin,
        )
        .await;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                let error = if committed.is_empty() {
                    error
                } else {
                    // Sanitise before the prelude so the name-hiding rewrite
                    // cannot erase what already committed.
                    sanitise_management_error(error).with_prelude(format!(
                        "already committed: {}; do not repeat them",
                        committed.join(", ")
                    ))
                };
                return (Err(error), queued);
            }
        };
        if step == BoardStep::Create {
            board = outcome.result["board"]
                .as_str()
                .and_then(|board| board.parse::<Id>().ok());
        } else if step == BoardStep::CreateGroup {
            board = outcome.result["group"]
                .as_str()
                .and_then(|group| group.parse::<Id>().ok());
        }
        queued.extend(outcome.queued);
        committed.push(step.committed(call, &outcome.result));
        results.push(outcome.result);
    }
    (Ok(board_composite(call, &results)), queued)
}

/// Records a composed write's answer under the action's own command.
///
/// A restart between the write steps and the loop's result then replays this
/// answer instead of failing the Run; a partial write keeps its explicit
/// error and is never recorded as a finished call.
async fn record_composed(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    command: Id,
    fingerprint: &str,
    result: Result<Value, ApiError>,
) -> Result<Value, ApiError> {
    let result = result?;
    management_pause::after_steps(log.bot).await;
    record_composite(plane, log.acting, command, fingerprint, &result).await?;
    management_pause::after_record(log.bot).await;
    Ok(result)
}

/// Runs the idempotent add-then-rename chain of `space_add_computer`.
///
/// The pairing claim commits under its own step command; the rename is a
/// second step whose command is deterministic, so a replay after a restart
/// answers the add from the record and only runs a rename that never landed.
async fn run_add_computer(
    context: &crate::commands::CommandContext<'_>,
    account: &crate::identity::Account,
    bot: Id,
    action: Id,
    fingerprint: &str,
    call: &SpaceManagementCall,
) -> (Result<Value, ApiError>, Vec<Id>) {
    let SpaceManagementCall::AddComputer(arguments) = call else {
        return (
            Err(ApiError::internal(
                "a different call reached the Local Computer writer",
            )),
            Vec::new(),
        );
    };
    let mut queued = Vec::new();
    let added = match crate::commands::computers::computer_add(
        &context.computers_env(),
        account,
        step_command(action, "add"),
        fingerprint.to_owned(),
        arguments.code.clone(),
        true,
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(error) => return (Err(error), queued),
    };
    queued.extend(added.queued);
    let added_result = added.result;
    management_pause::after_add(bot).await;
    let Some(target_name) = arguments.name.as_deref().map(str::trim) else {
        return (Ok(added_result), queued);
    };
    let added_name = added_result["name"].as_str().unwrap_or_default();
    if added_name == target_name {
        return (Ok(added_result), queued);
    }
    let Some(computer) = added_result["id"]
        .as_str()
        .and_then(|id| id.parse::<Id>().ok())
    else {
        return (
            Err(ApiError::internal(
                "the added Local Computer named no identifier",
            )),
            queued,
        );
    };
    match crate::commands::computers::computer_rename(
        &context.computers_env(),
        account,
        step_command(action, "rename"),
        fingerprint.to_owned(),
        computer,
        target_name.to_owned(),
    )
    .await
    {
        Ok(renamed) => {
            queued.extend(renamed.queued);
            (Ok(renamed.result), queued)
        }
        Err(error) => {
            let error = sanitise_management_error(error).with_prelude(format!(
                "already committed: Computer {computer} named {added_name:?}; do not repeat it"
            ));
            (Err(error), queued)
        }
    }
}

/// Runs one private solo Board, Group, or Task write for a self-container call.
///
/// `self_containers` has already rechecked the Bot's gate under the management
/// lock the caller lends here. The write assembly lives in this shared
/// orchestration module so the Runs domain builds no command context and calls
/// no sibling domain directly.
pub(crate) async fn serve_self_container<'a>(
    plane: &'a CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SelfContainerCall,
    run_message: Option<Id>,
    external_taint: bool,
    management: LockGuard<'a>,
) -> Result<Value, ApiError> {
    let account = plane.acting_account(log.acting)?;
    let mut context = plane.dispatch_context(action);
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
                crate::commands::CommandEnvelope {
                    context: &context.board_env(),
                    account: &account,
                    command_id: create_cmd,
                    fingerprint,
                },
                crate::commands::BoardCreateInput {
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
                    crate::commands::CommandEnvelope {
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
            // Confirm the target is writable for both the User and this Bot,
            // and that a shared or tainted cross-container write carries the
            // matching one-time approval.
            let (cross_container, is_shared) = {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                let run = state
                    .runs
                    .get(&log.run)
                    .ok_or_else(|| ApiError::conflict("the Run already ended"))?;
                let writable = neha_record::state::resolve_writable_target_container(
                    &state,
                    run,
                    Some(arguments.group),
                )
                .map_err(ApiError::forbidden)?;
                (writable.cross_container, writable.is_shared)
            };
            let mut approved_for_shared = false;
            if cross_container && (is_shared || external_taint) {
                let approval = plane
                    .store
                    .reader()
                    .approval_for_action(log.run, action)
                    .await
                    .map_err(crate::commands::store_error)?;
                let matching = approval.as_ref().is_some_and(|view| {
                    view.decided == Some(true)
                        && view.tool == neha_loop::tools::CREATE_TASK
                        && neha_loop::tools::parse_self_container(
                            neha_loop::tools::CREATE_TASK,
                            &view.arguments.to_string(),
                        ) == Ok(SelfContainerCall::CreateTask(arguments.clone()))
                });
                if (is_shared && !matching) || (external_taint && approval.is_some() && !matching) {
                    return Err(ApiError::forbidden(
                        neha_record::state::CROSS_CONTAINER_WRITE_APPROVAL_REQUIRED,
                    ));
                }
                approved_for_shared = is_shared && matching;
            }
            let assignee = arguments.assignee.or(Some(log.bot));
            let title = arguments.title.clone();
            let card_title =
                neha::record::fallback_task_card_title(title.as_deref(), &arguments.text);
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
                crate::commands::CommandEnvelope {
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
                crate::commands::TaskCreateOptions {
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
                    require_unshared_target: cross_container && !approved_for_shared,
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
            let card_message = match super::runs::self_containers::post_task_ref_card(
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
        SelfContainerCall::ListMyGroups { .. } => unreachable!("handled by self_containers"),
    };

    for bot in queued {
        plane.runs.enqueue_deps(log.deps, bot);
    }
    Ok(result)
}

/// Reads the pinned host key and planned-settings digest from the decided
/// `space_add_ssh_computer` approval for one action.
async fn ssh_approval_pin(
    plane: &CommandPlane,
    run: Id,
    action: Id,
) -> Result<(String, String), ApiError> {
    let approval = plane
        .store
        .reader()
        .approval_for_action(run, action)
        .await
        .map_err(crate::commands::store_error)?
        .filter(|view| {
            view.run == run
                && view.action == action
                && view.tool == SPACE_ADD_SSH_COMPUTER
                && view.reason == ApprovalReason::SpaceManagement
                && view.decided == Some(true)
        })
        .ok_or_else(|| {
            ApiError::forbidden(
                "space_add_ssh_computer needs an approved card with a pinned host key",
            )
        })?;
    let pin = approval.ssh_host_key_fingerprint.clone().ok_or_else(|| {
        ApiError::forbidden(
            "the approved card pinned no host key fingerprint for this SSH Computer",
        )
    })?;
    let digest = approval.ssh_settings.clone().ok_or_else(|| {
        ApiError::forbidden("the approved card recorded no SSH settings for this SSH Computer")
    })?;
    Ok((pin, digest))
}

/// Returns whether one management call asks to change a Bot's Plugins or Skills.
fn is_capability_bot_call(call: &SpaceManagementCall) -> bool {
    match call {
        SpaceManagementCall::InstallMcpUrl(_) => true,
        SpaceManagementCall::CreateBot(arguments) => {
            !arguments.plugins.is_empty() || !arguments.skills.is_empty()
        }
        SpaceManagementCall::UpdateBot(arguments) => {
            !arguments.enable_plugins.is_empty()
                || !arguments.disable_plugins.is_empty()
                || !arguments.enable_skills.is_empty()
                || !arguments.disable_skills.is_empty()
        }
        _ => false,
    }
}

/// Serves a Bot creation or update that also assembles Plugins and Skills.
///
/// The official packages are read before the lock order starts; roles,
/// management, and library are then taken in order, and the Bot handler takes
/// its own approvals and Computer-assignment locks after them. Every draft
/// lands in the handler's single append.
async fn serve_bot_capabilities(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SpaceManagementCall,
) -> Result<Value, ApiError> {
    check_authority(log)?;
    let command = Id::from_deterministic(0, &[b"space-tool", action.as_uuid().as_bytes()]);
    let fingerprint = tool_fingerprint(&call);
    let account = plane.acting_account(log.acting)?;
    let request_context = plane.dispatch_context(action);
    if let Some(result) =
        replay_capability_action(&request_context.bots_env(), &account, command, &fingerprint)
            .await?
    {
        return Ok(result);
    }
    let tool_name = call.name();
    let approval = plane
        .store
        .reader()
        .approval_for_action(log.run, action)
        .await
        .map_err(crate::commands::store_error)?;
    let approved = approval.as_ref().is_some_and(|view| {
        view.run == log.run
            && view.action == action
            && view.decided == Some(true)
            && view.reason == ApprovalReason::SpaceManagement
            && view.tool == tool_name
    });
    let mut capabilities = match &call {
        SpaceManagementCall::InstallMcpUrl(_) => BotCapabilities::default(),
        SpaceManagementCall::CreateBot(arguments) => BotCapabilities {
            enable_plugins: arguments.plugins.clone(),
            disable_plugins: Vec::new(),
            enable_skills: arguments.skills.clone(),
            disable_skills: Vec::new(),
        },
        SpaceManagementCall::UpdateBot(arguments) => BotCapabilities {
            enable_plugins: arguments.enable_plugins.clone(),
            disable_plugins: arguments.disable_plugins.clone(),
            enable_skills: arguments.enable_skills.clone(),
            disable_skills: arguments.disable_skills.clone(),
        },
        _ => unreachable!("only a capability-bearing Bot call reaches this branch"),
    };
    let mut prepared: PreparedCapabilities = prepare_capabilities(
        &request_context.bots_env(),
        &account,
        &capabilities.enable_plugins,
    )
    .await?;
    if let SpaceManagementCall::InstallMcpUrl(args) = &call
        && let Some(view) = approval
    {
        if !approved || view.acting != log.acting || view.bot != log.bot {
            return Err(ApiError::forbidden(
                "the MCP URL approval does not match this action",
            ));
        }
        let pin = view
            .mcp_url_plan
            .ok_or_else(|| ApiError::forbidden("missing approved MCP URL"))?;
        let url = mcp_url_plugin::PreparedUrlPlugin::new(pin, args, log.bot)?;
        capabilities.enable_plugins.push(url.name().to_owned());
        prepared.mcp_url = Some(Box::new(url));
    }
    let _roles = plane.locks.roles().await;
    let management = plane.locks.management().await;
    check_authority(log)?;
    let library = plane.locks.library().await;
    let mut context = plane.dispatch_context(action);
    // The handlers are called under the locks this tool already holds, so the
    // holds move into the context instead of flags claiming them.
    context.hold_library(library);
    context.hold_management(management);
    let (result, queued) = match call {
        SpaceManagementCall::InstallMcpUrl(args) => {
            let bot = args.bot.unwrap_or(log.bot);
            if !approved {
                // No card is only valid for a read-only repeat. Never upgrade
                // a stale no-op to a write if the binding changed in between.
                return mcp_url_plugin::already_bound(
                    &context.plugins_env(),
                    &account,
                    bot,
                    &args.url,
                )
                .await;
            }
            let outcome = crate::commands::bots::bot_update_with_capabilities(
                &context.bots_env(),
                &account,
                command,
                fingerprint,
                empty_bot_update(bot),
                capabilities,
                &mut prepared,
                approved,
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::CreateBot(arguments) => {
            let outcome = crate::commands::bots::bot_create_with_capabilities(
                &context.bots_env(),
                &account,
                command,
                fingerprint,
                BotCreate {
                    name: arguments.name,
                    description: arguments.description,
                    computer: arguments.computer,
                    thinking: arguments.thinking,
                    model: arguments.model,
                    picture: None,
                    instructions: arguments.instructions,
                },
                capabilities,
                &mut prepared,
                approved,
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        SpaceManagementCall::UpdateBot(arguments) => {
            let outcome = crate::commands::bots::bot_update_with_capabilities(
                &context.bots_env(),
                &account,
                command,
                fingerprint,
                BotUpdate {
                    name: arguments.name,
                    description: arguments.description,
                    clear_description: arguments.clear_description,
                    model: arguments.model,
                    thinking: arguments.thinking,
                    instructions: arguments.instructions,
                    clear_instructions: arguments.clear_instructions,
                    ..empty_bot_update(arguments.bot)
                },
                capabilities,
                &mut prepared,
                approved,
            )
            .await?;
            (outcome.result, outcome.queued)
        }
        _ => unreachable!("only a capability-bearing Bot call reaches this branch"),
    };
    for bot in queued {
        plane.runs.enqueue_deps(log.deps, bot);
    }
    Ok(result)
}

/// A capability-only update leaves every unrelated Bot setting unchanged.
fn empty_bot_update(bot: Id) -> BotUpdate {
    BotUpdate {
        bot,
        picture: None,
        computer: None,
        name: None,
        description: None,
        clear_description: false,
        full_access: None,
        full_access_consent: None,
        grants: None,
        grant_add: None,
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        grant_remove: None,
        model: None,
        thinking: None,
        reset_model: false,
        reset_thinking: false,
        response_mode: None,
        instructions: None,
        clear_instructions: false,
    }
}

/// Executes one approved SSH Computer create against the pinned host key.
///
/// The egress policy, address resolution, and authenticated host-key probe
/// happen before this tool takes any global lock. The management and approvals
/// locks are then held only while authority, the decided approval, the Vault
/// entry, its sealed generation, and the planned-settings digest are
/// revalidated; the exact credential the probe authenticated is then sealed
/// into the Computer (with its one-off credential removal, when needed) in one
/// atomic append.
async fn serve_add_ssh_computer(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    arguments: AddSshComputerArguments,
) -> Result<Value, ApiError> {
    check_authority(log)?;
    let call = SpaceManagementCall::AddSshComputer(arguments.clone());
    let command = Id::from_deterministic(0, &[b"space-tool", action.as_uuid().as_bytes()]);
    let fingerprint = tool_fingerprint(&call);
    let (pin, settings_digest) = ssh_approval_pin(plane, log.run, action).await?;
    let account = plane.acting_account(log.acting)?;

    // Resolve the Vault metadata and decrypt the credential without holding a
    // global lock. Nothing is dialed until the plan still matches the card.
    let target = ssh_create_target(&plane.state, log.acting, log.bot, log.run, &arguments)?;
    neha_ssh::validate_settings(&target.host, target.port, &target.username, &pin)
        .map_err(ApiError::invalid_argument)?;
    if planned_digest(&target, &pin) != settings_digest {
        return Err(ApiError::invalid_argument(
            "the SSH credential changed while its approval waited; nothing was created",
        ));
    }
    let auth = crate::vault::ssh_auth_from_credential(
        plane.store.backend(),
        &plane.state,
        plane.secrets.as_ref(),
        &crate::vault::VaultSshKeyValidator,
        log.acting,
        log.bot,
        log.run,
        target.entry,
    )
    .await
    .map_err(ApiError::invalid_argument)?;
    // Re-read the plan after the decryption: the generation this execution
    // authenticated must still be the one the card pinned. The approvals lock
    // later repeats this check before the append, so a replacement during the
    // probe cannot slip a different secret into the Computer.
    let target = {
        let current = ssh_create_target(&plane.state, log.acting, log.bot, log.run, &arguments)?;
        if planned_digest(&current, &pin) != settings_digest {
            return Err(ApiError::invalid_argument(
                "the SSH credential changed while it was being prepared; nothing was created",
            ));
        }
        current
    };

    // The egress policy and the authenticated host-key probe are the slow,
    // fallible work; run them before any global lock is held.
    if let Some(refusal) = plane.ssh.dial_refusal() {
        return Err(ApiError::invalid_argument(refusal));
    }
    let security = &plane.config.policy.security;
    crate::net::resolve_outbound_tcp(
        &target.host,
        target.port,
        security.allow_private_endpoints,
        &security.outbound_allowlist,
    )
    .await
    .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let probe_context = plane.dispatch_context(action);
    let probe = crate::commands::computers::computer_ssh_probe(
        &probe_context.computers_env(),
        &account,
        ComputerSshProbe {
            computer: None,
            host: target.host.clone(),
            port: target.port,
            username: target.username.clone(),
            auth: Some(auth.clone()),
            host_key_fingerprint: Some(pin.clone()),
        },
    )
    .await?;
    let probe: neha_space_api::responses::SshProbeResult = serde_json::from_value(probe.result)
        .map_err(|_| ApiError::internal("the SSH probe returned no result"))?;
    check_ssh_probe(&probe, &target, &pin)?;
    management_pause::after_ssh_probe(log.bot).await;

    // The remotes are done. From here to the append only local checks and the
    // atomic Record transaction run under the locks.
    let management = plane.locks.management().await;
    check_authority(log)?;
    let mut context = plane.dispatch_context(action);
    // The handler is called under the lock this tool already holds, so the
    // hold moves into the context instead of a flag claiming it.
    context.hold_management(management);
    let _approvals = plane.locks.approvals().await;

    let (pin_now, digest_now) = ssh_approval_pin(plane, log.run, action).await?;
    if pin_now != pin || digest_now != settings_digest {
        return Err(ApiError::invalid_argument(
            "the approved SSH card changed while its execution was prepared; nothing was created",
        ));
    }
    let target = ssh_create_target(&plane.state, log.acting, log.bot, log.run, &arguments)?;
    neha_ssh::validate_settings(&target.host, target.port, &target.username, &pin)
        .map_err(ApiError::invalid_argument)?;
    if planned_digest(&target, &pin) != settings_digest {
        return Err(ApiError::invalid_argument(
            "the SSH credential changed while its approval waited; nothing was created",
        ));
    }
    let create = ComputerSshCreate {
        name: target.name.clone(),
        host: target.host.clone(),
        port: target.port,
        username: target.username.clone(),
        auth,
        host_key_fingerprint: pin,
        working_dir: (!target.workspace.is_empty()).then(|| target.workspace.clone()),
        sharing: target.sharing,
        read_only: target.read_only,
    };
    let drop_credential = (target.ephemeral_run == Some(log.run)).then_some(target.entry);
    let outcome = crate::commands::computers::computer_ssh_create_after_probe(
        &context.computers_env(),
        &account,
        command,
        fingerprint,
        create,
        drop_credential,
    )
    .await?;
    Ok(outcome.result)
}

/// Refuses a probe that did not reach the pinned host or sign in.
///
/// SFTP is optional: a host that authenticates but refuses the SFTP subsystem
/// still records its Computer, and the failing subsystem is reported by the
/// actions that need it rather than making the host unreachable.
fn check_ssh_probe(
    probe: &neha_space_api::responses::SshProbeResult,
    target: &SshCreateTarget,
    pin: &str,
) -> Result<(), ApiError> {
    if !probe.reachable {
        let reason = probe
            .error
            .clone()
            .unwrap_or_else(|| format!("cannot reach {}:{}", target.host, target.port));
        return Err(ApiError::invalid_argument(reason));
    }
    if probe.host_key_fingerprint.as_deref() != Some(pin) {
        return Err(ApiError::invalid_argument(format!(
            "the host at {}:{} no longer presents the approved host key {pin}; no Computer was created",
            target.host, target.port
        )));
    }
    if !probe.auth_ok {
        let reason = probe.error.clone().unwrap_or_else(|| {
            format!(
                "the SSH credential for {}@{}:{} was refused",
                target.username, target.host, target.port
            )
        });
        return Err(ApiError::invalid_argument(reason));
    }
    Ok(())
}

/// Appends to or replaces one Board Canvas document.
///
/// An append reads the current text and saves the combination; a writer that
/// lands in between makes the save conflict, so the append reads again and
/// retries a bounded number of times instead of overwriting the other writer.
async fn route_canvas(
    context: &crate::commands::CommandContext<'_>,
    account: &crate::identity::Account,
    board: Id,
    command: Id,
    fingerprint: &str,
    canvas: &BoardCanvasWriteArguments,
) -> Result<crate::commands::Outcome, ApiError> {
    for attempt in 0..3 {
        let (content, revision, is_group) = {
            let state = context
                .state()
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let (current, is_group) = match state.container_kind(board) {
                Some(neha_record::state::ContainerKind::Board) => {
                    let view = state
                        .reads_board(board, account.id)
                        .ok_or_else(|| ApiError::not_found("no such Board or Group"))?;
                    (view.canvas.as_ref(), false)
                }
                Some(neha_record::state::ContainerKind::Group) => {
                    let group = state
                        .groups
                        .get(&board)
                        .filter(|group| !group.archived && group.grants().can_post(account.id))
                        .ok_or_else(|| ApiError::not_found("no such Board or Group"))?;
                    (group.canvas.as_ref(), true)
                }
                _ => return Err(ApiError::not_found("no such Board or Group")),
            };
            let (next_content, next_rev) = match canvas.mode {
                BoardCanvasMode::Append => {
                    let text = current.map_or("", |existing| existing.content.as_str());
                    let separator = if text.is_empty() || text.ends_with('\n') {
                        ""
                    } else {
                        "\n"
                    };
                    (
                        format!("{text}{separator}{}", canvas.content),
                        current.map_or(0, |existing| existing.revision),
                    )
                }
                BoardCanvasMode::Replace => match canvas.expected_revision {
                    Some(expected) => {
                        if let Some(existing) = current
                            && existing.revision != expected
                        {
                            return Err(ApiError::conflict(format!(
                                "the Canvas is at revision {}, expected {expected}",
                                existing.revision
                            )));
                        }
                        (canvas.content.clone(), expected)
                    }
                    None if current.is_some() => {
                        return Err(ApiError::invalid_argument(
                            "replacing an existing Canvas needs expected_revision or mode append",
                        ));
                    }
                    None => (canvas.content.clone(), 0),
                },
            };
            (next_content, next_rev, is_group)
        };
        let save_result = if is_group {
            Box::pin(crate::commands::group_canvas_save(
                &context.chats_env(),
                account,
                command,
                fingerprint.to_owned(),
                board,
                revision,
                content,
            ))
            .await
        } else {
            Box::pin(crate::commands::board_canvas_save(
                envelope(&context.board_env(), account, command, fingerprint),
                board,
                revision,
                content,
            ))
            .await
        };
        match save_result {
            Ok(outcome) => return Ok(outcome),
            Err(error)
                if attempt < 2
                    && canvas.mode == BoardCanvasMode::Append
                    && error.code() == neha::error::ErrorCode::Conflict
                    && error.message().contains("revision") =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    }
    Err(ApiError::conflict(
        "the Canvas changed while the note was appended; try again",
    ))
}

/// Rebuilds a composed write's answer when only its steps were recorded.
///
/// The steps run in order and a failed step records nothing, so finding every
/// expected step proves the whole write committed even though the action's own
/// command never recorded the composite answer.
pub(crate) async fn recover_composite(
    plane: &CommandPlane,
    action: Id,
    acting: Id,
    run_bot: Id,
    run_chat: Id,
    call: &SpaceManagementCall,
    fingerprint: &str,
) -> Result<Option<Value>, neha_record_sql::store::StoreError> {
    if let SpaceManagementCall::AddComputer(arguments) = call {
        return recover_add_computer(plane, action, acting, arguments, fingerprint).await;
    }
    let store = plane.store.as_ref();
    let Some(steps) = board_steps(call) else {
        return Ok(None);
    };
    if steps.is_empty() {
        return Ok(None);
    }
    let mut results = Vec::new();
    for step in &steps {
        let command = step_command(action, &step.label());
        let Some(record) = store.command(command).await? else {
            return Ok(None);
        };
        if record.fingerprint != fingerprint {
            return Ok(None);
        }
        let Some(result) = record.result else {
            return Ok(None);
        };
        results.push(result);
    }
    let mut answer = board_composite(call, &results);
    // If a `space_route_to_board` Task creation from a 1:1 Chat committed its
    // Task step before a crash prevented posting its `task_ref` Card, finish
    // the idempotent Card write now so the Chat link is never lost on recovery.
    if let SpaceManagementCall::RouteToBoard(route) = call
        && let Some(task_args) = &route.task
        && plane.state.read().is_ok_and(|state| {
            state.container_kind(run_chat) == Some(neha_record::state::ContainerKind::Chat)
        })
        && let Some(task_id) = answer
            .get("task")
            .and_then(Value::as_str)
            .and_then(|raw| raw.parse::<Id>().ok())
        && let Some(thread_id) = answer
            .get("message")
            .and_then(Value::as_str)
            .and_then(|raw| raw.parse::<Id>().ok())
    {
        let final_state: neha::record::TaskState = answer
            .get("state")
            .cloned()
            .and_then(|raw| serde_json::from_value(raw).ok())
            .unwrap_or(neha::record::TaskState::Ready);
        let card_title =
            neha::record::fallback_task_card_title(task_args.title.as_deref(), &task_args.text);
        let context = plane.dispatch_context(action);
        if let Ok(card_message) = super::runs::self_containers::post_task_ref_card_raw(
            context.core(),
            run_bot,
            acting,
            run_chat,
            b"space-route-task-card",
            action,
            task_id,
            route.board,
            thread_id,
            card_title,
            final_state,
        )
        .await
            && let Some(object) = answer.as_object_mut()
        {
            object.insert("card_message".to_owned(), json!(card_message));
        }
    }
    Ok(Some(answer))
}

/// Rebuilds a Local Computer claim's answer from its add and optional rename
/// step commands.
///
/// The add step's recorded answer names the Computer the rename step changed;
/// when the target name already matched the machine's own name no rename ran.
/// A claim whose rename was required but never recorded completes that
/// deterministic step now, so a stop between the two steps still finishes the
/// approved call instead of leaving it unknown.
async fn recover_add_computer(
    plane: &CommandPlane,
    action: Id,
    acting: Id,
    arguments: &AddComputerArguments,
    fingerprint: &str,
) -> Result<Option<Value>, neha_record_sql::store::StoreError> {
    let store = plane.store.as_ref();
    let Some(added_record) = store.command(step_command(action, "add")).await? else {
        return Ok(None);
    };
    if added_record.fingerprint != fingerprint {
        return Ok(None);
    }
    let Some(added) = added_record.result else {
        return Ok(None);
    };
    let Some(target_name) = arguments.name.as_deref().map(str::trim) else {
        return Ok(Some(added));
    };
    if added["name"].as_str() == Some(target_name) {
        return Ok(Some(added));
    }
    if let Some(renamed_record) = store.command(step_command(action, "rename")).await? {
        if renamed_record.fingerprint != fingerprint {
            return Ok(None);
        }
        return Ok(renamed_record.result);
    }
    // The add step committed and the process stopped before the rename step.
    // Finish that deterministic step now: it is the only work the approved
    // call still owes, and its command id makes a repeated recovery a replay.
    let Some(computer) = added["id"].as_str().and_then(|id| id.parse::<Id>().ok()) else {
        return Ok(None);
    };
    let Ok(account) = plane.acting_account(acting) else {
        return Ok(None);
    };
    let context = plane.dispatch_context(action);
    match crate::commands::computers::computer_rename(
        &context.computers_env(),
        &account,
        step_command(action, "rename"),
        fingerprint.to_owned(),
        computer,
        target_name.to_owned(),
    )
    .await
    {
        Ok(outcome) => Ok(Some(outcome.result)),
        Err(_) => Ok(None),
    }
}

/// A test seam: a test stops a composed write after its last step commits but
/// before the action records the composite answer, or right after it does.
#[cfg(feature = "test-support")]
pub(crate) mod management_pause {
    use neha::id::Id;

    static AFTER_STEPS: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();
    static AFTER_RECORD: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();
    static AFTER_ADD: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();
    static AFTER_SSH_PROBE: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

    /// Pauses the Bot's next composed write after its last step committed.
    pub(crate) fn pause_after_steps_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
        AFTER_STEPS.arm(bot)
    }

    /// Pauses the Bot's next Local Computer claim after its add step committed
    /// and before its optional rename step.
    pub(crate) fn pause_after_add_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
        AFTER_ADD.arm(bot)
    }

    /// Pauses the Bot's next SSH Computer create after its authenticated probe
    /// and before it takes the management and approvals locks.
    pub(crate) fn pause_after_ssh_probe_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
        AFTER_SSH_PROBE.arm(bot)
    }

    /// Pauses the Bot's next composed write after its composite answer recorded.
    pub(crate) fn pause_after_record_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
        AFTER_RECORD.arm(bot)
    }

    /// Waits for the test to release a write whose steps all committed.
    pub(crate) async fn after_steps(bot: Id) {
        AFTER_STEPS.hit(&bot).await;
    }

    /// Waits for the test to release a claim paused before its rename step.
    pub(crate) async fn after_add(bot: Id) {
        AFTER_ADD.hit(&bot).await;
    }

    /// Waits for the test to release an SSH create paused after its probe.
    pub(crate) async fn after_ssh_probe(bot: Id) {
        AFTER_SSH_PROBE.hit(&bot).await;
    }

    /// Waits for the test to release a write that recorded its answer.
    pub(crate) async fn after_record(bot: Id) {
        AFTER_RECORD.hit(&bot).await;
    }
}

/// The no-op seam a build without test support compiles.
#[cfg(not(feature = "test-support"))]
pub(crate) mod management_pause {
    use neha::id::Id;

    pub(crate) async fn after_add(_bot: Id) {}
    pub(crate) async fn after_ssh_probe(_bot: Id) {}
    pub(crate) async fn after_steps(_bot: Id) {}
    pub(crate) async fn after_record(_bot: Id) {}
}

/// Fails unless the Run may present a navigation-only action Card.
///
/// Primary Bots hold `present_action` through Space management; a non-Primary
/// Bot in its owner's 1:1 attended Chat holds it through the `containers`
/// group so it can open a solo Board or Group it created or hand the User a
/// direct button when an action belongs to the UI or Primary Bot.
fn check_present_action_authority(log: &RunLog<'_>) -> Result<(), ApiError> {
    let state = log
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if check_authority_state(&state, log).is_ok() {
        return Ok(());
    }
    if super::runs::self_containers::self_containers_gate_refusal(
        &state,
        log.bot,
        log.acting,
        log.chat,
        Some(log.run),
    )
    .is_none()
    {
        return Ok(());
    }
    Err(ApiError::forbidden(
        "this Run cannot present an action Card",
    ))
}

/// Fails unless the Run still manages the acting User's Space.
fn check_authority(log: &RunLog<'_>) -> Result<(), ApiError> {
    let state = log
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    check_authority_state(&state, log)
}

fn check_authority_state(state: &State, log: &RunLog<'_>) -> Result<(), ApiError> {
    let run = state
        .runs
        .get(&log.run)
        .ok_or_else(|| ApiError::internal("the run is gone"))?;
    if refuses_subagent_context(state, log.run) {
        return Err(ApiError::forbidden("a Subagent does not manage the Space"));
    }
    if run.bot != log.bot || run.acting != log.acting || !state.manages_space(run.bot, run.acting) {
        return Err(ApiError::forbidden(
            "this Run cannot manage the acting User's Space",
        ));
    }
    Ok(())
}

/// Returns a refusal that names no object the acting User cannot read.
///
/// A handler's access error names the Bot it refused (`<User> cannot use
/// <Bot> yet`). The Model reads this result, so the name stays inside the
/// Space's own UI and never reaches a management Run.
fn sanitise_management_error(error: ApiError) -> ApiError {
    if error.message().contains(" cannot use ") {
        ApiError::forbidden("a Bot this call names is not available to the acting User")
    } else {
        error
    }
}

/// The most Members one `space_list_members` answer carries.
const MAX_LISTED_MEMBERS: usize = 200;

/// The most action Cards one Run may present.
const MAX_ACTION_CARDS_PER_RUN: usize = 2;

/// Returns the active Members of the Space without contact details.
fn list_members(state: &State) -> Value {
    let mut members: Vec<_> = state.users.values().collect();
    members.sort_by(|left, right| {
        left.display_name
            .cmp(&right.display_name)
            .then_with(|| left.id.cmp(&right.id))
    });
    members.truncate(MAX_LISTED_MEMBERS);
    let members: Vec<Value> = members
        .into_iter()
        .map(|user| {
            json!({
                "id": user.id,
                "display_name": user.display_name,
                "role": user.role.as_str(),
            })
        })
        .collect();
    json!({"members": members})
}

/// Validate before creating an invitation: the staged Card must be readable
/// by every Pod that can still serve this Space.
pub(super) async fn invitation_card_landing(
    plane: &CommandPlane,
    acting: Id,
    kind: &str,
    id: Id,
) -> Result<String, ApiError> {
    let state = plane
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    super::landing::validate_landing_target(&state, acting, kind, id)
}

/// Creates one restricted Space invitation and stages its Card.
///
/// Only a Hosted Space offers invitations; the Host directory enforces that
/// the acting subject is the Space Owner or an Admin. The tool never returns
/// or records a token or URL.
async fn serve_create_invite(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    command: Id,
    fingerprint: &str,
    arguments: CreateInvitationArguments,
) -> Result<Value, ApiError> {
    if plane.deployment == DeploymentMode::Local || plane.solo_local() {
        return Err(ApiError::invalid_argument(
            "invitations require a Hosted Space; a Local Space cannot create invitation links",
        ));
    }
    let landing_title = match (&arguments.landing_kind, arguments.landing_id) {
        (None, None) => None,
        (Some(kind), Some(landing_id)) => {
            Some(invitation_card_landing(plane, log.acting, kind, landing_id).await?)
        }
        _ => {
            return Err(ApiError::invalid_argument(
                "landing_kind and landing_id are named together or not at all",
            ));
        }
    };
    let label = arguments
        .label
        .as_deref()
        .map(str::trim)
        .filter(|label| !label.is_empty());
    if let Some(label) = label
        && (label.chars().count() > neha::record::MAX_INVITATION_LABEL_CHARS
            || label.chars().any(char::is_control))
    {
        return Err(ApiError::invalid_argument(format!(
            "an invitation label is 1 to {} characters without control characters",
            neha::record::MAX_INVITATION_LABEL_CHARS
        )));
    }
    let max_uses = arguments.max_uses.unwrap_or(1);
    if !(1..=10).contains(&max_uses) {
        return Err(ApiError::invalid_argument(
            "an invitation admits between 1 and 10 uses",
        ));
    }
    let subject = plane
        .identity
        .delegated_subject(log.acting)
        .await
        .map_err(crate::error::identity_error)?
        .ok_or_else(|| {
            ApiError::forbidden("this Space has no Hosted identity for the acting User")
        })?;
    let request_id = format!("tool:{action}");
    let invitation = plane
        .directory
        .create_invitation_for_subject(
            &plane.space_id,
            &subject,
            label,
            max_uses,
            arguments.landing_kind.as_deref(),
            arguments.landing_id,
            Some(request_id.as_str()),
        )
        .await
        .map_err(ApiError::from)?;
    let reference = InvitationCardReference {
        invitation_id: invitation.id,
        created_by: log.acting,
        max_uses: invitation.max_uses,
        expires_at: invitation.expires_at,
        landing_kind: invitation
            .landing_kind
            .clone()
            .or_else(|| arguments.landing_kind.clone()),
        landing_id: invitation.landing_id.or(arguments.landing_id),
        landing_title: invitation.landing_title.clone().or(landing_title),
        label: invitation
            .label
            .clone()
            .or_else(|| label.map(str::to_owned)),
    };
    reference
        .validate()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let card = CardData {
        kind: INVITATION_CARD_KIND.to_owned(),
        file: None,
        input: Some(serde_json::to_value(&reference).map_err(crate::commands::json_error)?),
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
    };
    card.validate()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let result = json!({
        "invitation_id": reference.invitation_id,
        "status": invitation.status,
        "landing_kind": reference.landing_kind,
        "landing_title": reference.landing_title,
        "expires_at": reference.expires_at,
        "max_uses": reference.max_uses,
    });
    plane
        .store
        .record_command_result(command, fingerprint, log.acting, result.clone())
        .await
        .map_err(crate::commands::store_error)?;
    log.stage_card(
        action,
        vec![
            MessageDraft::bot_card(
                log.bot,
                log.acting,
                log.chat,
                Id::new(),
                String::new(),
                Some(log.run),
                card,
            )
            .into_draft(),
        ],
    );
    Ok(result)
}

/// Presents one navigation-only action bar in the acting Run's reply.
///
/// The target is validated against the Space's current state and each Run may
/// present at most two action Cards. The Card is staged so it commits in the
/// same append as the action's result.
pub(crate) async fn present_action(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    arguments: ActionCardInput,
) -> Result<Value, ApiError> {
    check_present_action_authority(log)?;
    let input = arguments.normalized();
    input
        .validate()
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    validate_action_target(plane, log, &input).await?;
    let card = CardData {
        kind: ACTION_CARD_KIND.to_owned(),
        file: None,
        input: Some(serde_json::to_value(&input).map_err(crate::commands::json_error)?),
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
    };
    card.validate()
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let draft = MessageDraft::bot_card(
        log.bot,
        log.acting,
        log.chat,
        Id::new(),
        String::new(),
        Some(log.run),
        card,
    )
    .into_draft();
    // Count the action Cards this Run already committed; the batch cold read
    // may load only part of the history, so the record is the authority.
    let recorded = recorded_action_cards(plane, log).await?;
    let mut cards = log
        .cards
        .lock()
        .map_err(|_| ApiError::internal("card lock"))?;
    let staged = cards
        .values()
        .flatten()
        .filter(|draft| {
            draft.kind == neha::record::EventKind::MessageAdded
                && draft
                    .data
                    .get("card")
                    .and_then(|card| card.get("kind"))
                    .and_then(Value::as_str)
                    == Some(ACTION_CARD_KIND)
        })
        .count();
    if recorded.saturating_add(staged) >= MAX_ACTION_CARDS_PER_RUN {
        return Err(ApiError::invalid_argument(
            "at most two action cards may be presented in one Run",
        ));
    }
    cards.insert(action, vec![draft]);
    Ok(json!({"presented": true}))
}

/// Counts the action Cards a Run's committed Messages already carry.
async fn recorded_action_cards(plane: &CommandPlane, log: &RunLog<'_>) -> Result<usize, ApiError> {
    let run_seq = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .runs
            .get(&log.run)
            .map(|run| run.seq)
            .ok_or_else(|| ApiError::internal("the run is gone"))?
    };
    let reader = plane.store.reader();
    let mut recorded = 0usize;
    let mut cursor = run_seq;
    loop {
        let Ok(page) = reader
            .message_page(neha_record_sql::store::read::MessagePageQuery {
                chat: log.chat,
                thread: None,
                roots_only: false,
                after: Some(cursor),
                before: None,
                message: None,
                limit: 256,
            })
            .await
        else {
            return Err(ApiError::internal("the record could not be read"));
        };
        if page.messages.is_empty() {
            break;
        }
        let mut last = cursor;
        for message in &page.messages {
            last = message.seq;
            if message.run == Some(log.run)
                && message
                    .card
                    .as_ref()
                    .is_some_and(|card| card.kind == ACTION_CARD_KIND)
            {
                recorded += 1;
            }
        }
        if !page.has_more || last <= cursor {
            break;
        }
        cursor = last;
    }
    Ok(recorded)
}

/// Checks that a presentation target exists and the acting User may open it.
async fn validate_action_target(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    input: &ActionCardInput,
) -> Result<(), ApiError> {
    let target = &input.target;
    let acting = log.acting;
    let solo_local = plane.solo_local();
    match target {
        ActionTarget::Settings {
            section: SettingsSection::General | SettingsSection::Members,
            ..
        } if solo_local => {
            return Err(ApiError::forbidden(
                "a personal Local Space does not offer that Settings section",
            ));
        }
        ActionTarget::Board {
            open: BoardOpen::Share,
            ..
        } if solo_local => {
            return Err(ApiError::forbidden(
                "a personal Local Space does not share Boards",
            ));
        }
        ActionTarget::RemoteAccess if plane.deployment != DeploymentMode::Local => {
            return Err(ApiError::forbidden(
                "remote access is available only in the Local desktop app",
            ));
        }
        _ => {}
    }
    match target {
        ActionTarget::PluginAddUrl { add_url, name } => {
            mcp_url_plugin::policy(&plane.dispatch_context(Id::new()).plugins_env(), add_url)
                .await?;
            let tainted = neha_record::state::taint::run_external_tainted_reader(
                &log.store().reader(),
                log.state(),
                log.run,
            )
            .await;
            let display = [
                input.label.as_str(),
                input.description.as_deref().unwrap_or_default(),
                name.as_deref().unwrap_or_default(),
            ];
            neha_bot::run::check_mcp_url_for_log(log, add_url, tainted, &display)
                .await
                .map_err(ApiError::forbidden)?;
            check_present_action_authority(log)?;
        }
        ActionTarget::Plugin { plugin } => {
            let installed = {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                state
                    .plugins
                    .iter()
                    .any(|view| view.name == *plugin || view.plugin.to_string() == *plugin)
            };
            if !installed && crate::builtin_plugins::find(plugin).is_none() {
                return Err(ApiError::not_found("no such plugin"));
            }
        }
        ActionTarget::Board { board_id, open } => {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let Some(board) = state.reads_board(*board_id, acting) else {
                return Err(ApiError::not_found("no such Board"));
            };
            if *open == BoardOpen::Share && !board.grants().can_manage(acting) {
                return Err(ApiError::forbidden(
                    "only a Board manager may share the Board",
                ));
            }
        }
        ActionTarget::Group { group_id, .. } => {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if state.reads_group(*group_id, acting).is_none() {
                return Err(ApiError::not_found("no such Group"));
            }
        }
        ActionTarget::Settings { .. }
        | ActionTarget::RemoteAccess
        | ActionTarget::PluginsTab { .. }
        | ActionTarget::Automations => {}
    }
    Ok(())
}

async fn read(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SpaceManagementCall,
) -> Result<Value, ApiError> {
    let (shared_container, shared_chat) = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let chat = state.runs.get(&log.run).map_or(log.chat, |run| run.chat);
        (
            neha_record::state::StateAccess::is_shared_container(&*state, chat),
            chat,
        )
    };
    if shared_container {
        match &call {
            SpaceManagementCall::ListGroups
            | SpaceManagementCall::ListBoards
            | SpaceManagementCall::AttentionSummary => {
                return Err(ApiError::forbidden(
                    "This shared Group or Board cannot read Space-wide overviews; ask the User to return to a 1:1 Chat to inspect them.",
                ));
            }
            SpaceManagementCall::ReadBoard(arguments) if arguments.board != shared_chat => {
                return Err(ApiError::forbidden(
                    "This shared Group or Board cannot read another Group or Board; ask the User to return to a 1:1 Chat to inspect it.",
                ));
            }
            SpaceManagementCall::ReadContext(arguments) if arguments.board != shared_chat => {
                return Err(ApiError::forbidden(
                    "This shared Group or Board cannot read another Group or Board; ask the User to return to a 1:1 Chat to inspect it.",
                ));
            }
            _ => {}
        }
    }
    match call {
        SpaceManagementCall::ListBots => {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            // The check and the answer read the same snapshot.
            check_authority_state(&state, log)?;
            Ok(json!({"bots": list_bots(&state, plane, log.acting)}))
        }
        SpaceManagementCall::ListComputers => {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            check_authority_state(&state, log)?;
            let run = state
                .runs
                .get(&log.run)
                .ok_or_else(|| ApiError::internal("the run is gone"))?;
            Ok(json!({
                "computers": list_computers(
                    &state,
                    plane,
                    log.acting,
                    run,
                )
            }))
        }
        SpaceManagementCall::ListGroups => {
            let group_ids: Vec<Id> = {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                check_authority_state(&state, log)?;
                state
                    .group_order
                    .iter()
                    .copied()
                    .filter(|group| state.reads_group(*group, log.acting).is_some())
                    .take(MAX_LISTED_BOARDS)
                    .collect()
            };
            let task_counts = plane
                .store
                .reader()
                .task_state_counts_for_groups(&group_ids)
                .await
                .map_err(crate::commands::store_error)?;
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            check_authority_state(&state, log)?;
            let mut counts_by_group = std::collections::HashMap::<Id, BoardTaskCounts>::new();
            for (group, states) in &task_counts {
                let entry = counts_by_group.entry(*group).or_default();
                for (task_state, count) in states {
                    for _ in 0..*count {
                        entry.add(*task_state);
                    }
                }
            }
            let all_readable: Vec<&neha_record::state::GroupView> = state
                .group_order
                .iter()
                .filter_map(|group| state.reads_group(*group, log.acting))
                .collect();
            let truncated = all_readable.len() > MAX_LISTED_BOARDS;
            let groups = all_readable
                .into_iter()
                .take(MAX_LISTED_BOARDS)
                .map(|group| {
                    let counts = counts_by_group.get(&group.id).cloned().unwrap_or_default();
                    let mut row = json!({
                        "id": group.id,
                        "name": group.name,
                        "owner": group.owner,
                        "archived": group.archived,
                        "created": group.created,
                        "members": group.members,
                        "everyone": group.everyone,
                        "tasks": counts.json(),
                        "canvas_present": group.canvas.as_ref().is_some_and(|canvas| !canvas.content.trim().is_empty()),
                    });
                    if let Some(description) = &group.description {
                        row["description"] = json!(description);
                    }
                    if let Some(board_id) = group.board_id {
                        row["board_id"] = json!(board_id);
                    }
                    row
                })
                .collect::<Vec<_>>();
            Ok(json!({
                "groups": groups,
                "truncated": truncated,
            }))
        }
        SpaceManagementCall::ListBoards => {
            let board_ids: Vec<Id> = {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                check_authority_state(&state, log)?;
                let mut boards = state
                    .boards
                    .values()
                    .filter(|board| state.reads_board(board.board, log.acting).is_some())
                    .collect::<Vec<_>>();
                boards.sort_by_key(|board| (board.archived, board.created, board.board));
                boards.truncate(MAX_LISTED_BOARDS);
                boards.into_iter().map(|board| board.board).collect()
            };
            let task_counts = plane
                .store
                .reader()
                .task_state_counts_for_groups(&board_ids)
                .await
                .map_err(crate::commands::store_error)?;
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            check_authority_state(&state, log)?;
            Ok(list_boards(&state, log.acting, &task_counts))
        }
        SpaceManagementCall::ReadBoard(arguments) => {
            read_board(plane, log, action, arguments).await
        }
        SpaceManagementCall::ReadContext(arguments) => read_context(plane, log, arguments).await,
        SpaceManagementCall::ListCapabilities => {
            {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                check_authority_state(&state, log)?;
            }
            let (plugins, oauth_clients) = match plane.deployment_plugins().await {
                Ok(deployment) => (Some(deployment.plugins), Some(deployment.oauth_clients)),
                Err(error) => {
                    tracing::warn!(
                        target: "neha::space",
                        event = "capabilities.available_plugins_dropped",
                        error = %neha::diagnostics::scrub_error(&error.to_string()),
                        "omitting available_plugins because deployment plugin settings cannot be read"
                    );
                    (None, None)
                }
            };
            let snapshot = {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                check_authority_state(&state, log)?;
                capabilities_snapshot(&state, log.acting, plugins.as_ref())
            };
            let context = plane.dispatch_context(action);
            render_capabilities(&context, snapshot, log.acting, oauth_clients.as_deref()).await
        }
        SpaceManagementCall::ListMembers => {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            check_authority_state(&state, log)?;
            Ok(list_members(&state))
        }
        SpaceManagementCall::Info => {
            {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                check_authority_state(&state, log)?;
            }
            let info = crate::commands::space_info::space_info(
                &plane.dispatch_context(action).accounts_env(),
            )
            .await?;
            serde_json::to_value(info).map_err(crate::commands::json_error)
        }
        SpaceManagementCall::AttentionSummary => {
            {
                let state = plane
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                check_authority_state(&state, log)?;
            }
            let account = plane.acting_account(log.acting)?;
            let context = plane.dispatch_context(action);
            let summary =
                crate::commands::attention::attention_summary(&context.attention_env(), &account)
                    .await?;
            // A capability revoked while the reads ran ends the answer: the
            // check and the returned data are the same authority.
            check_authority(log)?;
            Ok(summary)
        }
        _ => Err(ApiError::internal(
            "a write call reached the read dispatcher",
        )),
    }
}

/// The most Boards one list answers with.
const MAX_LISTED_BOARDS: usize = 100;
/// The most Tasks one Board read answers with.
const MAX_BOARD_TASKS: usize = 50;
/// The most recent Outputs one Board read answers with.
const MAX_BOARD_OUTPUTS: usize = 5;

/// The Task counts one Board row carries.
#[derive(Clone, Default)]
struct BoardTaskCounts {
    total: u32,
    draft: u32,
    waiting: u32,
    ready: u32,
    claimed: u32,
    blocked: u32,
    paused: u32,
    completed: u32,
    failed: u32,
    canceled: u32,
}

impl BoardTaskCounts {
    fn add(&mut self, state: TaskState) {
        self.total += 1;
        match state {
            TaskState::Draft => self.draft += 1,
            TaskState::Waiting => self.waiting += 1,
            TaskState::Ready => self.ready += 1,
            TaskState::Claimed => self.claimed += 1,
            TaskState::InProgress => self.claimed += 1,
            TaskState::Blocked => self.blocked += 1,
            TaskState::Paused => self.paused += 1,
            TaskState::Completed => self.completed += 1,
            TaskState::Failed => self.failed += 1,
            TaskState::Canceled => self.canceled += 1,
        }
    }

    fn json(&self) -> Value {
        json!({
            "total": self.total,
            "blocked": self.blocked,
            "by_state": {
                "draft": self.draft,
                "waiting": self.waiting,
                "ready": self.ready,
                "claimed": self.claimed,
                "blocked": self.blocked,
                "paused": self.paused,
                "completed": self.completed,
                "failed": self.failed,
                "canceled": self.canceled,
            },
        })
    }
}

fn list_boards(
    state: &State,
    acting: Id,
    task_counts: &std::collections::HashMap<
        Id,
        std::collections::HashMap<neha::record::TaskState, usize>,
    >,
) -> Value {
    let mut boards = state
        .boards
        .values()
        .filter(|board| state.reads_board(board.board, acting).is_some())
        .collect::<Vec<_>>();
    boards.sort_by_key(|board| (board.archived, board.created, board.board));
    let truncated = boards.len() > MAX_LISTED_BOARDS;
    boards.truncate(MAX_LISTED_BOARDS);
    let mut counts = std::collections::HashMap::<Id, BoardTaskCounts>::new();
    for (group, states) in task_counts {
        let entry = counts.entry(*group).or_default();
        for (task_state, count) in states {
            for _ in 0..*count {
                entry.add(*task_state);
            }
        }
    }
    let rows = boards
        .into_iter()
        .map(|board| {
            let counts = counts.get(&board.board).cloned().unwrap_or_default();
            let mut row = json!({
                "board": board.board,
                "name": board.name,
                "owner": board.owner,
                "archived": board.archived,
                "created": board.created,
                "tasks": counts.json(),
                "claimants": board.claimants.iter().map(|bot| bot_ref(state, acting, *bot)).collect::<Vec<_>>(),
                "canvas_present": board.canvas.as_ref().is_some_and(|canvas| !canvas.content.trim().is_empty()),
            });
            if let Some(description) = &board.description {
                row["description"] = json!(description);
            }
            row
        })
        .collect::<Vec<_>>();
    json!({"boards": rows, "truncated": truncated})
}

async fn read_board(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    arguments: ReadBoardArguments,
) -> Result<Value, ApiError> {
    let include_canvas = arguments.include_canvas.unwrap_or(true);
    let container = arguments.board;
    let (board_meta, canvas) = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        check_authority_state(&state, log)?;
        if let Some(view) = state.reads_board(container, log.acting) {
            let claimants = view
                .claimants
                .iter()
                .map(|bot| bot_ref(&state, log.acting, *bot))
                .collect::<Vec<_>>();
            let canvas = if include_canvas {
                view.canvas.as_ref().map(|canvas| {
                    json!({
                        "revision": canvas.revision,
                        "content": canvas.content,
                        "updated_at": canvas.updated_at,
                        "updated_by": canvas.updated_by,
                    })
                })
            } else {
                None
            };
            let mut meta = json!({
                "board": view.board,
                "kind": "board",
                "name": view.name,
                "owner": view.owner,
                "archived": view.archived,
                "created": view.created,
                "tags": view.tags,
                "claimants": claimants,
            });
            if let Some(description) = &view.description {
                meta["description"] = json!(description);
            }
            (meta, canvas)
        } else if let Some(group) = state.reads_group(container, log.acting) {
            let canvas = if include_canvas {
                group.canvas.as_ref().map(|canvas| {
                    json!({
                        "revision": canvas.revision,
                        "content": canvas.content,
                        "updated_at": canvas.updated_at,
                        "updated_by": canvas.updated_by,
                    })
                })
            } else {
                None
            };
            let mut meta = json!({
                "board": group.id,
                "kind": "group",
                "name": group.name,
                "owner": group.owner,
                "archived": group.archived,
                "created": group.created,
                "tags": [],
                "claimants": [],
            });
            if let Some(description) = &group.description {
                meta["description"] = json!(description);
            }
            (meta, canvas)
        } else {
            return Err(ApiError::not_found("no such Board or Group"));
        }
    };
    // The Task list is the container's own read path, so a Grant change between
    // the two reads refuses the Tasks instead of exposing them.
    let (tasks, thread_live) = crate::commands::list_tasks_with_live_from_bot(
        plane.store.as_ref(),
        &plane.state,
        container,
        log.acting,
    )
    .await?;
    let tasks_total = tasks.len();
    let selected = select_board_tasks(&tasks, &thread_live);
    let tasks_truncated = selected.len() < tasks_total;
    let account = plane.acting_account(log.acting)?;
    let context = plane.dispatch_context(action);
    let library = crate::commands::page::container_library(
        context.core(),
        &account,
        container,
        None,
        None,
        None,
        true,
    )
    .await?
    .result;
    let library = serde_json::from_value::<BoardLibraryResult>(library)
        .map_err(|_| ApiError::internal("the Library read returned no Library"))?;
    let pages = library
        .pages
        .iter()
        .take(MAX_BOARD_OUTPUTS)
        .map(|page| {
            json!({
                "page": page.id,
                "title": page.title,
                "access": page.access,
                "bot": page.bot,
                "updated": page.updated,
            })
        })
        .collect::<Vec<_>>();
    let files = library
        .files
        .iter()
        .rev()
        .take(MAX_BOARD_OUTPUTS)
        .map(|file| {
            json!({
                "file": file.id,
                "name": file.name,
                "media_type": file.media_type,
                "size": file.size,
                "author": file.author,
                "at": file.at,
            })
        })
        .collect::<Vec<_>>();
    // A management capability revoked while the reads ran ends the answer:
    // the check and the returned data are the same authority.
    check_authority(log)?;
    let mut answer = json!({
        "board": board_meta,
        "tasks": selected,
        "tasks_total": tasks_total,
        "tasks_truncated": tasks_truncated,
        "library": {"pages": pages, "files": files},
    });
    if include_canvas {
        answer["canvas"] = canvas.unwrap_or(Value::Null);
    }
    Ok(answer)
}

/// The most Thread Messages one context read returns when the Model asks
/// without a tail.
const DEFAULT_CONTEXT_TAIL: u32 = 20;

/// The most Thread Messages one context read ever returns.
const MAX_CONTEXT_TAIL: u32 = 50;

/// Reads one Thread tail or one Library Page body from a readable Board or Group.
///
/// The caller may read the Board or Group, so every object it names is checked
/// against that container: a Thread that belongs elsewhere and a Page the
/// container does not own both answer `not_found`, exactly as an unknown id
/// does. The final check fences a Grant revoked while the reads ran.
async fn read_context(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    arguments: ReadContextArguments,
) -> Result<Value, ApiError> {
    let container = arguments.board;
    {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        check_authority_state(&state, log)?;
        if state.reads_board(container, log.acting).is_none()
            && state.reads_group(container, log.acting).is_none()
        {
            return Err(ApiError::not_found("no such Board or Group"));
        }
    }
    let answer = match (arguments.thread, arguments.page) {
        (Some(thread), None) => {
            read_thread_tail(
                plane,
                container,
                thread,
                arguments.tail,
                arguments.before_seq.and_then(neha::seq::Seq::from_i64),
                log.acting,
            )
            .await?
        }
        (None, Some(page)) => read_library_page(plane, log.acting, container, page).await?,
        _ => {
            return Err(ApiError::invalid_argument(
                "read exactly one Thread or Page",
            ));
        }
    };
    let state = plane
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    check_authority_state(&state, log)?;
    if state.reads_board(container, log.acting).is_none()
        && state.reads_group(container, log.acting).is_none()
    {
        return Err(ApiError::not_found("no such Board or Group"));
    }
    Ok(answer)
}

/// Whether this Run is a Subagent, which never reads Space context.
///
/// The tool offer already withholds the management family from a Subagent;
/// this is the hard boundary behind that offer.
fn refuses_subagent_context(state: &State, run: Id) -> bool {
    state
        .runs
        .get(&run)
        .is_some_and(|run| run.subagent.is_some())
}

/// Reads the newest Messages of one Thread the Board owns.
async fn read_thread_tail(
    plane: &CommandPlane,
    board: Id,
    thread: Id,
    tail: Option<u32>,
    before_seq: Option<neha::seq::Seq>,
    acting: Id,
) -> Result<Value, ApiError> {
    let reader = plane.store.reader();
    if reader
        .thread(Some(board), thread)
        .await
        .map_err(crate::commands::store_error)?
        .is_none()
    {
        return Err(ApiError::not_found("no such Thread"));
    }
    let live = plane
        .store
        .last_seq()
        .await
        .map_err(crate::commands::store_error)?;
    let tail = tail
        .unwrap_or(DEFAULT_CONTEXT_TAIL)
        .clamp(1, MAX_CONTEXT_TAIL) as usize;
    let messages = reader
        .read_conversation_window(neha_record_sql::store::read::HistoryWindowRequest {
            chat: board,
            thread: Some(thread),
            around_seq: None,
            after_seq: None,
            before_seq,
            max_seq: live,
            limit: tail + 1,
        })
        .await
        .map_err(crate::commands::store_error)?;
    let mut truncated = messages.len() > tail;
    let start = messages.len().saturating_sub(tail);
    let messages = &messages[start..];
    let file_ids = messages
        .iter()
        .flat_map(neha_record::state::MessageView::file_ids)
        .collect::<Vec<_>>();
    let files = reader
        .files_in_scope(board, file_ids)
        .await
        .map_err(crate::commands::store_error)?;
    let mut page_ids: Vec<Id> = Vec::new();
    for message in messages {
        if let Some(page) = neha_bot::run::page_reference(message)
            && !page_ids.contains(&page.page)
        {
            page_ids.push(page.page);
        }
    }
    let pages: std::collections::HashMap<Id, PageView> = if page_ids.is_empty() {
        std::collections::HashMap::new()
    } else {
        reader
            .pages_by_ids(&page_ids, Some(page_ids.len()))
            .await
            .map_err(crate::commands::store_error)?
            .into_iter()
            .map(|page| (page.id, page))
            .collect()
    };
    let state = plane
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    // The answer envelope (board, thread, cursors) rides above the rows; the
    // same 1 KiB reserve the Page body and the Bot API use keeps the whole
    // document inside the history answer bound.
    let budget = neha_bot::run::MAX_ANSWER_BYTES.saturating_sub(1024);
    let mut rows = Vec::new();
    let mut bytes = 2;
    for message in messages.iter().rev() {
        let row = thread_row(message, &files, &pages, &state, acting);
        let size = serde_json::to_string(&row)
            .map(|row| row.len() + 1)
            .unwrap_or(usize::MAX);
        if bytes + size > budget {
            truncated = true;
            break;
        }
        bytes += size;
        rows.push(row);
    }
    // A single Message larger than the whole answer still says something: its
    // opening survives so the Model can decide whether to narrow the read.
    if rows.is_empty()
        && let Some(newest) = messages.last()
    {
        // JSON escaping can expand the text (a NUL costs six bytes), so cut
        // until the serialized row itself fits the history answer bound.
        let original = &newest.text;
        let mut end = original.len().min(neha_bot::run::MAX_ANSWER_BYTES / 2);
        loop {
            while end > 0 && !original.is_char_boundary(end) {
                end -= 1;
            }
            let row =
                oversized_thread_row(newest, &files, &pages, &state, acting, &original[..end]);
            let size = serde_json::to_string(&row).map_or(usize::MAX, |row| row.len());
            if size <= budget || end == 0 {
                rows.push(row);
                break;
            }
            end = end.saturating_mul(3) / 4;
        }
        truncated = true;
    }
    rows.reverse();
    Ok(json!({
        "board": board,
        "thread": thread,
        "messages": rows,
        "truncated": truncated,
    }))
}

/// Every attachment in one Thread row, in canonical order.
fn message_file_refs(
    message: &neha_record::state::MessageView,
    files: &std::collections::HashMap<Id, neha_record::state::FileView>,
) -> Vec<Value> {
    message
        .file_ids()
        .into_iter()
        .map(|file| {
            json!({
                "file": file,
                "name": files.get(&file).map(|view| view.name.clone()),
            })
        })
        .collect()
}

/// One normal Thread row; `file` keeps the first attachment for older callers.
fn thread_row(
    message: &MessageView,
    files: &std::collections::HashMap<Id, neha_record::state::FileView>,
    pages: &std::collections::HashMap<Id, PageView>,
    state: &State,
    acting: Id,
) -> Value {
    let (author_kind, author_name) = author_fields(state, message.author);
    let page = thread_page_json(message, pages, state, acting);
    let attachments = message_file_refs(message, files);
    json!({
        "message": message.id,
        "author": message.author,
        "author_kind": author_kind,
        "author_name": author_name,
        "acting": message.acting,
        "text": message.text,
        "file": attachments.first().cloned().unwrap_or(Value::Null),
        "files": attachments,
        "page": page,
        "at": message.at,
        "seq": message.seq,
    })
}

/// The opening of one oversized Thread row still exposes every attachment.
fn oversized_thread_row(
    message: &MessageView,
    files: &std::collections::HashMap<Id, neha_record::state::FileView>,
    pages: &std::collections::HashMap<Id, PageView>,
    state: &State,
    acting: Id,
    text: &str,
) -> Value {
    let (author_kind, author_name) = author_fields(state, message.author);
    let page = thread_page_json(message, pages, state, acting);
    json!({
        "message": message.id,
        "author": message.author,
        "author_kind": author_kind,
        "author_name": author_name,
        "acting": message.acting,
        "text": text,
        "file": message.file_ids().first().copied(),
        "files": message_file_refs(message, files),
        "page": page,
        "at": message.at,
        "seq": message.seq,
    })
}

/// The display kind and name of one Message author.
fn author_fields(state: &State, author: Author) -> (&'static str, String) {
    match author {
        Author::User(user) => (
            "user",
            state
                .users
                .get(&user)
                .map_or_else(|| user.to_string(), |view| view.display_name.clone()),
        ),
        Author::Bot(bot) => (
            "bot",
            state
                .bots
                .get(&bot)
                .map_or_else(|| bot.to_string(), |view| view.name.clone()),
        ),
    }
}

/// The Page reference one Thread row carries, with its live title when found.
fn thread_page_json(
    message: &MessageView,
    pages: &std::collections::HashMap<Id, PageView>,
    state: &State,
    acting: Id,
) -> Value {
    let Some(page) = neha_bot::run::page_reference(message) else {
        return Value::Null;
    };
    let title = pages
        .get(&page.page)
        .filter(|view| state.can_read_page(&view.access, view.owner, view.chat, acting))
        .map(|view| sanitize_display_text(&view.title, MAX_ENTITY_TITLE_CHARS))
        .filter(|title| !title.is_empty());
    match title {
        Some(title) => json!({
            "page": page.page,
            "version": page.version,
            "title": title,
        }),
        None => json!({"page": page.page, "version": page.version}),
    }
}

/// Reads one Library Page the Board owns, within its ACL and the answer bound.
async fn read_library_page(
    plane: &CommandPlane,
    acting: Id,
    board: Id,
    page: Id,
) -> Result<Value, ApiError> {
    let view = plane
        .store
        .reader()
        .page_by_id(page)
        .await
        .map_err(crate::commands::store_error)?
        .ok_or_else(|| ApiError::not_found("no such Page"))?;
    {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if view.chat != board || !state.can_read_page(&view.access, view.owner, view.chat, acting) {
            return Err(ApiError::not_found("no such Page"));
        }
    }
    let body = plane
        .blobs
        .get(&view.sha256)
        .await
        .map_err(|_| ApiError::internal("the Page body could not be read"))?;
    let (content, truncated) = bounded_page_content(&body);
    // A share change while the body was read fences the answer, exactly as
    // the Library read does after it collects its summaries.
    let fresh = plane
        .store
        .reader()
        .page_by_id(page)
        .await
        .map_err(crate::commands::store_error)?
        .ok_or_else(|| ApiError::not_found("no such Page"))?;
    {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if fresh.chat != board
            || !state.can_read_page(&fresh.access, fresh.owner, fresh.chat, acting)
        {
            return Err(ApiError::not_found("no such Page"));
        }
    }
    Ok(json!({
        "board": board,
        "page": {
            "page": view.id,
            "title": view.title,
            "media_type": view.media_type,
            "version": view.current_version,
            "owner": view.owner,
            "size": view.size,
        },
        "content": content,
        "truncated": truncated,
    }))
}

/// Reads a Page body as text bounded by its serialized JSON size.
///
/// JSON escaping can expand a body several times (a NUL costs six bytes), so
/// the cut is measured after escaping, not on the raw bytes.
fn bounded_page_content(body: &[u8]) -> (String, bool) {
    let text = String::from_utf8_lossy(body).into_owned();
    let budget = neha_bot::run::MAX_ANSWER_BYTES.saturating_sub(1024);
    if serde_json::to_string(&text).is_ok_and(|json| json.len() <= budget) {
        return (text, false);
    }
    let mut end = text.len().min(budget / 2);
    loop {
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        let candidate = &text[..end];
        if serde_json::to_string(candidate).is_ok_and(|json| json.len() <= budget) {
            return (candidate.to_owned(), true);
        }
        if end == 0 {
            return (String::new(), true);
        }
        end = end.saturating_mul(3) / 4;
    }
}

/// Returns the Tasks one Board read shows: the open work plus recent results.
fn select_board_tasks(
    tasks: &[TaskView],
    thread_live: &std::collections::HashMap<Id, crate::commands::ThreadLiveSummary>,
) -> Vec<Value> {
    let mut ordered = tasks.to_vec();
    ordered.sort_by_key(|task| (task.created, task.task));
    let (mut selected, mut closed): (Vec<TaskView>, Vec<TaskView>) = ordered
        .into_iter()
        .partition(|task| !is_terminal(task.state));
    closed.sort_by_key(|task| std::cmp::Reverse((task.changed_seq, task.task)));
    for task in closed {
        if selected.len() >= MAX_BOARD_TASKS {
            break;
        }
        selected.push(task);
    }
    selected.truncate(MAX_BOARD_TASKS);
    selected
        .into_iter()
        .map(|task| {
            let live = thread_live.get(&task.thread);
            let title = task
                .title
                .as_deref()
                .map(|title| sanitize_display_text(title, MAX_ENTITY_TITLE_CHARS))
                .filter(|title| !title.is_empty())
                .or_else(|| live.and_then(|live| live.fallback_title.clone()));
            let mut row = json!({
                "task": task.task,
                "thread": task.thread,
                "state": task.state,
                "owner": task.owner,
                "assignee": task.assignee,
                "claimed_by": task.claimed_by,
                "tags": task.tags,
                "needs": task.needs,
            });
            if let Some(title) = &title {
                row["title"] = json!(title);
            }
            if let Some(live) = live {
                crate::commands::apply_thread_live_fields(&mut row, title.as_deref(), live);
            }
            row
        })
        .collect()
}

fn is_terminal(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Completed | TaskState::Failed | TaskState::Canceled
    )
}

/// Returns a Bot identifier with its name when the acting User may use it.
fn bot_ref(state: &State, acting: Id, bot: Id) -> Value {
    let view = state.can_use_bot(bot, acting);
    let mut reference = json!({"id": bot, "name": view.map(|view| view.name.clone())});
    // A description is discovery metadata, so it follows the same visibility
    // as the name: a Bot the acting User cannot use reveals neither.
    if let Some(description) = view.and_then(|view| view.description.clone()) {
        reference["description"] = json!(description);
    }
    reference
}

fn list_bots(state: &State, plane: &CommandPlane, acting: Id) -> Vec<Value> {
    let primary = state.primary_bot(acting);
    let mut bots = state
        .bots
        .values()
        .filter(|bot| bot.owner == acting)
        .collect::<Vec<_>>();
    bots.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.id.cmp(&right.id))
    });
    bots.into_iter()
        .map(|bot| {
            let computer = state.computers.get(&bot.computer);
            let online = computer.is_some_and(|computer| {
                viewed_computer(
                    computer,
                    &plane.runtime,
                    &plane.links,
                    &plane.ssh,
                    plane.worker_runtime.as_deref(),
                    plane.compute_meter.as_ref(),
                )
                .online
            });
            let status = state
                .runs
                .values()
                .filter(|run| run.bot == bot.id)
                .filter(|run| run.status.is_active())
                .max_by_key(|run| run.seq)
                .map_or("idle", |run| match run.status {
                    RunStatus::Waiting => "waiting",
                    _ => "working",
                });
            let skills = state
                .skills_of(bot.id)
                .into_iter()
                .map(|skill| json!({"id": skill.id, "name": skill.name}))
                .collect::<Vec<_>>();
            let mcps = state
                .mcps_of(bot.id, acting)
                .into_iter()
                .map(|server| json!({"id": server.server, "name": server.name}))
                .collect::<Vec<_>>();
            json!({
                "id": bot.id,
                "name": bot.name,
                "description": bot.description,
                "owner": bot.owner,
                "is_primary": primary == Some(bot.id),
                "computer": bot.computer,
                "computer_online": online,
                "model": bot.model.or_else(|| state.default_model().map(|model| model.id)),
                "thinking": bot.thinking,
                "access": bot
                    .access
                    .clone()
                    .normalized(|user| state.users.contains_key(&user)),
                "instructions": bot.instructions,
                "skills": skills,
                "mcp_servers": mcps,
                "status": status,
            })
        })
        .collect()
}

fn list_computers(
    state: &State,
    plane: &CommandPlane,
    acting: Id,
    run: &neha_record::state::RunView,
) -> Vec<Value> {
    let mut computers = state
        .computers
        .values()
        .filter(|computer| computer.owner == acting)
        .collect::<Vec<_>>();
    computers.sort_by_key(|computer| computer.id);
    computers
        .into_iter()
        .map(|computer| {
            let view = viewed_computer(
                computer,
                &plane.runtime,
                &plane.links,
                &plane.ssh,
                plane.worker_runtime.as_deref(),
                plane.compute_meter.as_ref(),
            );
            let online = view.online;
            let is_local = view.kind == "local";
            let platform_os = plane.links.platform_os(computer.id);
            let is_windows = platform_os == Some(neha_computer::channel::PlatformOs::Windows)
                || (platform_os.is_none()
                    && plane.links.path_style(computer.id) == neha::folder::PathStyle::Windows);
            let has_driver = plane.links.has_app_driver(computer.id, &computer.kind);
            let link_reason = plane.links.app_control_unavailable_reason(computer.id);
            let app_control = neha_bot::computer_access::run_allows_app_control(state, run)
                && plane.offers_apps(state, &view, acting)
                && plane.permission_granted(computer.id, "accessibility") == Some(true);
            let app_control_reason = if is_local && !app_control {
                let flag = neha::flags::FeatureFlag::LocalAppControl;
                Some(if run.subagent.is_some() {
                    "subagent"
                } else if !state.attended_for_management(run) {
                    "unattended"
                } else if view.owner != acting {
                    "owner_only"
                } else if !plane
                    .effective_flags()
                    .is_enabled(flag, state.labs_override_for(acting, flag.as_key()))
                {
                    "feature_disabled"
                } else if !online {
                    "offline"
                } else {
                    link_reason
                })
            } else {
                None
            };
            let mut json = serde_json::to_value(view).unwrap_or(Value::Null);
            let Some(object) = json.as_object_mut() else {
                return json;
            };
            if is_local {
                object.insert("app_control".to_owned(), json!(app_control));
            }
            if computer.kind == "local" && is_windows && online && has_driver {
                let locked = link_reason == "desktop_locked";
                object.insert(
                    "permissions".to_owned(),
                    json!([{
                        "kind": "desktop_session",
                        "state": if locked { "locked" } else { "unlocked" },
                    }]),
                );
            }
            if let Some(reason) = app_control_reason {
                object.insert("app_control_reason".to_owned(), json!(reason));
            }
            json
        })
        .collect()
}

/// The owned State snapshot one capabilities read renders after releasing
/// the State lock: everything except the async package descriptions and MCP
/// connection checks.
struct CapabilitiesSnapshot {
    allow_custom_mcp_urls: bool,
    models: Vec<Value>,
    skills: Vec<Value>,
    mcp_servers: Vec<Value>,
    available_plugins: Vec<Value>,
    installed: Vec<InstalledPluginSnapshot>,
}

/// One installed Plugin's projected components and display facts.
struct InstalledPluginSnapshot {
    plugin: Id,
    name: String,
    description: Option<String>,
    digest: String,
    enabled: bool,
    skills: Vec<String>,
    mcps: Vec<neha_record::state::McpServerView>,
    requires_confirmation: bool,
}

fn capabilities_snapshot(
    state: &State,
    acting: Id,
    plugins: Option<&crate::config::PluginsConfig>,
) -> CapabilitiesSnapshot {
    let mut models = state.models.values().collect::<Vec<_>>();
    models.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.id.cmp(&right.id))
    });
    let models = models
        .into_iter()
        .map(|model| {
            json!({
                "id": model.id,
                "name": model.name,
                "context_limit": model.context_limit,
                "max_output": model.max_output,
                "reads_images": model.reads_images,
                "thinks": model.thinks,
                "tools": model.tools,
                "is_default": model.is_default,
            })
        })
        .collect::<Vec<_>>();
    let skills = state
        .skills
        .iter()
        .filter(|skill| {
            skill.library == SkillLibrary::Space
                || skill.bot.is_some_and(|bot| {
                    state
                        .bots
                        .get(&bot)
                        .is_some_and(|owner| owner.owner == acting)
                })
        })
        .filter(|skill| state.plugin_offers(skill.plugin))
        .map(|skill| json!({"id": skill.id, "name": skill.name, "description": skill.description}))
        .collect::<Vec<_>>();
    let mcps = state
        .mcps
        .iter()
        .filter(|server| {
            server.scope == McpScope::Space
                || (server.scope == McpScope::User && server.user == Some(acting))
        })
        .filter(|server| state.plugin_offers(server.plugin))
        .map(|server| json!({"id": server.server, "name": server.name, "scope": server.scope}))
        .collect::<Vec<_>>();
    let available_plugins = match plugins {
        Some(plugins) if plugins.builtin_index => crate::builtin_plugins::entries()
            .iter()
            .filter(|package| {
                !plugins
                    .hidden_builtins
                    .iter()
                    .any(|hidden| hidden == package.name)
            })
            .filter(|package| !state.plugins.iter().any(|view| view.name == package.name))
            .map(|package| {
                json!({
                    "name": package.name,
                    "description": package.description,
                })
            })
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let installed = state
        .plugins
        .iter()
        .map(|view| {
            let mut skill_names = Vec::with_capacity(view.skills.len());
            let mut has_scripts = false;
            for id in &view.skills {
                if let Some(skill) = state.skill(*id) {
                    if skill.library != SkillLibrary::Space {
                        continue;
                    }
                    skill_names.push(skill.name.clone());
                    has_scripts |= !skill.scripts.is_empty();
                }
            }
            let servers = view
                .servers
                .iter()
                .filter_map(|id| state.mcp(*id).cloned())
                .filter(|server| {
                    server.scope == McpScope::Space
                        || (server.scope == McpScope::User && server.user == Some(acting))
                })
                .collect::<Vec<_>>();
            let requires_confirmation = !view.servers.is_empty() || has_scripts;
            let description = (view.source == crate::builtin_plugins::OFFICIAL)
                .then(|| {
                    crate::builtin_plugins::find(&view.name)
                        .map(|package| package.description.to_owned())
                })
                .flatten();
            InstalledPluginSnapshot {
                plugin: view.plugin,
                name: view.name.clone(),
                description,
                digest: view.digest.clone(),
                enabled: view.enabled,
                skills: skill_names,
                mcps: servers,
                requires_confirmation,
            }
        })
        .collect();
    CapabilitiesSnapshot {
        allow_custom_mcp_urls: plugins.is_some_and(|config| config.allow_custom_mcp_urls),
        models,
        skills,
        mcp_servers: mcps,
        available_plugins,
        installed,
    }
}

/// Renders one capabilities snapshot, reading package descriptions and MCP
/// connection facts without holding the State lock.
async fn render_capabilities(
    context: &CommandContext<'_>,
    snapshot: CapabilitiesSnapshot,
    acting: Id,
    oauth_clients: Option<&[crate::config::OAuthClientConfig]>,
) -> Result<Value, ApiError> {
    let mut installed_plugins = Vec::with_capacity(snapshot.installed.len());
    for plugin in snapshot.installed {
        let description = match plugin.description {
            Some(description) => description,
            None => super::plugins::read_installed_archive(context.blobs(), &plugin.digest)
                .await
                .ok()
                .and_then(|files| crate::plugins::validate(&files).ok())
                .and_then(|package| package.manifest.description)
                .unwrap_or_default(),
        };
        let mut mcps = Vec::with_capacity(plugin.mcps.len());
        for server in &plugin.mcps {
            mcps.push(json!({
                "name": server.name,
                "connected": mcp_connected(context.secrets(), server, acting, None, oauth_clients).await?,
            }));
        }
        installed_plugins.push(json!({
            "id": plugin.plugin,
            "name": plugin.name,
            "description": description,
            "enabled": plugin.enabled,
            "skills": plugin.skills,
            "mcps": mcps,
            "requires_confirmation": plugin.requires_confirmation,
        }));
    }
    Ok(json!({
        "allow_custom_mcp_urls": snapshot.allow_custom_mcp_urls,
        "models": snapshot.models,
        "skills": snapshot.skills,
        "mcp_servers": snapshot.mcp_servers,
        "available_plugins": snapshot.available_plugins,
        "installed_plugins": installed_plugins,
    }))
}

#[cfg(test)]
mod tests {
    use neha_loop::tools::UpdateBoardArguments;
    use neha_record::state::StateCollections as _;

    use super::*;

    #[test]
    fn update_board_schedules_grants_before_fields() {
        let bot = Id::new();
        let arguments: UpdateBoardArguments = serde_json::from_value(json!({
            "board": Id::new(),
            "claimants": [bot],
            "grants": [{"principal": {"kind": "bot", "id": bot}, "role": "post"}],
        }))
        .unwrap();
        let call = SpaceManagementCall::UpdateBoard(arguments);
        assert_eq!(
            board_steps(&call),
            Some(vec![BoardStep::Grant(0), BoardStep::Fields])
        );
    }

    #[test]
    fn a_page_body_is_bounded_after_json_escaping() {
        // A NUL byte becomes six characters in JSON; a raw-byte cut at the
        // budget would serialize far past it.
        let (content, truncated) = bounded_page_content(&vec![0u8; 20 * 1024]);
        assert!(truncated, "a NUL-heavy body is cut");
        let size = serde_json::to_string(&content).unwrap().len();
        assert!(
            size <= neha_bot::run::MAX_ANSWER_BYTES.saturating_sub(1024),
            "the escaped body fits the answer budget: {size}"
        );
    }

    /// Builds one active Run, optionally a Subagent's, over a minimal Space.
    fn state_with_run(subagent: Option<Id>) -> (State, Id) {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let event = |kind, author, acting, data, seq| neha::record::Event {
            seq: neha::seq::Seq::from_i64(seq).unwrap(),
            kind,
            version: neha::record::KIND_VERSION,
            at: neha::time::Timestamp::UNIX_EPOCH,
            author,
            acting,
            command: None,
            data,
        };
        let mut state = State::default();
        for event in [
            event(
                neha::record::EventKind::UserJoined,
                neha::record::Author::User(owner),
                None,
                json!({"display_name": "Eve", "is_admin": false}),
                1,
            ),
            event(
                neha::record::EventKind::ComputerCreated,
                neha::record::Author::User(owner),
                None,
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/subagent",
                }),
                2,
            ),
            event(
                neha::record::EventKind::BotCreated,
                neha::record::Author::User(owner),
                None,
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                3,
            ),
            event(
                neha::record::EventKind::ChatCreated,
                neha::record::Author::User(owner),
                None,
                json!({"chat": chat, "owner": owner, "bot": bot}),
                4,
            ),
            event(
                neha::record::EventKind::RunQueued,
                neha::record::Author::Bot(bot),
                Some(owner),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                    "subagent": subagent,
                }),
                5,
            ),
            event(
                neha::record::EventKind::RunStarted,
                neha::record::Author::Bot(bot),
                Some(owner),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                    "subagent": subagent,
                }),
                6,
            ),
        ] {
            neha_record::state::apply_event(
                &mut state,
                &mut neha_record::state::ColdStore::complete(),
                &event,
            )
            .unwrap();
        }
        (state, run)
    }

    #[test]
    fn a_subagent_run_refuses_space_context() {
        let (normal, normal_run) = state_with_run(None);
        assert!(!refuses_subagent_context(&normal, normal_run));
        let (subagent, subagent_run) = state_with_run(Some(Id::new()));
        assert!(refuses_subagent_context(&subagent, subagent_run));
    }

    #[test]
    fn thread_rows_keep_the_first_file_and_expose_every_attachment() {
        let first = Id::new();
        let second = Id::new();
        let chat = Id::new();
        let owner = Id::new();
        let page_id = Id::new();
        let mut state = State::default();
        neha_record::state::apply_event(
            &mut state,
            &mut neha_record::state::ColdStore::complete(),
            &neha::record::Event {
                seq: neha::seq::Seq::from_i64(1).unwrap(),
                kind: neha::record::EventKind::UserJoined,
                version: neha::record::KIND_VERSION,
                at: neha::time::Timestamp::UNIX_EPOCH,
                author: Author::User(owner),
                acting: None,
                command: None,
                data: json!({"display_name": "Ada", "is_admin": false}),
            },
        )
        .unwrap();
        let author = Author::User(owner);
        let files = [first, second].map(|id| {
            (
                id,
                neha_record::state::FileView {
                    id,
                    chat,
                    name: format!("{id}.txt"),
                    media_type: "text/plain".to_owned(),
                    sha256: String::new(),
                    size: 1,
                    author,
                    acting: None,
                    at: neha::time::Timestamp::UNIX_EPOCH,
                    seq: neha::seq::Seq::from_i64(2).unwrap(),
                },
            )
        });
        let files = files.into_iter().collect();
        let message: neha_record::state::MessageView = serde_json::from_value(json!({
            "id": Id::new(),
            "chat": chat,
            "author": author,
            "acting": null,
            "text": "delivered",
            "file": first,
            "files": [first, second],
            "at": neha::time::Timestamp::UNIX_EPOCH,
            "seq": neha::seq::Seq::from_i64(3).unwrap(),
            "run": null,
            "card": {
                "kind": neha::record::PAGE_CARD_KIND,
                "input": {"page": page_id, "version": 2},
            },
        }))
        .unwrap();
        let pages = std::collections::HashMap::from([(
            page_id,
            PageView {
                id: page_id,
                chat,
                owner,
                bot: Id::new(),
                title: "Plan report".to_owned(),
                access: neha::record::PageAccess::Group,
                read_only: false,
                current_version: 2,
                media_type: "text/html".to_owned(),
                size: 12,
                sha256: "a".repeat(64),
                created: neha::time::Timestamp::UNIX_EPOCH,
                updated: neha::time::Timestamp::UNIX_EPOCH,
                seq: neha::seq::Seq::from_i64(2).unwrap(),
                public_link: None,
            },
        )]);

        let row = thread_row(&message, &files, &pages, &state, owner);
        assert_eq!(row["file"]["file"], json!(first));
        assert_eq!(row["files"][0]["file"], json!(first));
        assert_eq!(row["files"][1]["file"], json!(second));
        assert_eq!(row["author_kind"], json!("user"));
        assert_eq!(row["author_name"], json!("Ada"));
        assert_eq!(
            row["page"],
            json!({"page": page_id, "version": 2, "title": "Plan report"})
        );

        let oversized = oversized_thread_row(&message, &files, &pages, &state, owner, "deliv");
        assert_eq!(oversized["file"], json!(first));
        assert_eq!(oversized["files"][0]["file"], json!(first));
        assert_eq!(oversized["files"][1]["file"], json!(second));
        assert_eq!(oversized["author_name"], json!("Ada"));
        assert_eq!(
            oversized["page"],
            json!({"page": page_id, "version": 2, "title": "Plan report"}),
            "the oversized row keeps the same author and Page metadata"
        );
    }

    #[test]
    fn board_task_rows_carry_task_titles_with_thread_preview_fallback() {
        let task_with_title = Id::new();
        let task_without_title = Id::new();
        let titled = TaskView {
            task: task_with_title,
            group: Id::new(),
            root_message: Id::new(),
            origin_message: None,
            external_taint: None,
            thread: Id::new(),
            title: Some("Write launch notes".to_owned()),
            owner: Id::new(),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            state: TaskState::Ready,
            active_run: None,
            claimed_by: None,
            created: neha::time::Timestamp::UNIX_EPOCH,
            changed_seq: neha::seq::Seq::from_i64(1).unwrap(),
            state_reason: None,
            state_history: None,

            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
        };
        let untitled = TaskView {
            task: task_without_title,
            thread: Id::new(),
            title: None,
            root_message: Id::new(),
            ..titled.clone()
        };
        let thread_live = std::collections::HashMap::from([(
            untitled.thread,
            crate::commands::ThreadLiveSummary {
                fallback_title: Some("Preview of the untitled task".to_owned()),
                last_activity: neha::time::Timestamp::UNIX_EPOCH,
                activity: neha_record::state::LiveActivity::Idle,
                waiting_kind: None,
                viewer_activity: neha_record::state::LiveActivity::Idle,
                running_processes: 0,
                latest_author_kind: Some("bot"),
                latest_preview: Some("Preview of the untitled task".to_owned()),
                next_wake_at: None,
                next_wake_reason: None,
            },
        )]);
        let rows = select_board_tasks(&[titled, untitled], &thread_live);
        let title_of = |task: Id| {
            rows.iter()
                .find(|row| row["task"] == json!(task))
                .and_then(|row| row["title"].as_str().map(str::to_owned))
        };
        assert_eq!(
            title_of(task_with_title),
            Some("Write launch notes".to_owned())
        );
        assert_eq!(
            title_of(task_without_title),
            Some("Preview of the untitled task".to_owned())
        );
        let untitled_row = rows
            .iter()
            .find(|row| row["task"] == json!(task_without_title))
            .unwrap();
        assert_eq!(untitled_row["activity"], json!("idle"));
        assert_eq!(untitled_row["latest_author_kind"], json!("bot"));
        assert!(
            untitled_row.get("latest_preview").is_none(),
            "latest_preview equal to title should not duplicate title"
        );
    }

    #[test]
    fn list_capabilities_reports_uninstalled_visible_official_plugins() {
        let mut state = State::default();
        let acting = Id::new();
        let config = crate::config::PluginsConfig {
            builtin_index: true,
            hidden_builtins: vec!["linear".to_owned()],
            ..Default::default()
        };

        let listed = capabilities_snapshot(&state, acting, Some(&config));
        let names: Vec<&str> = listed
            .available_plugins
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"coding"),
            "coding is discoverable before install: {names:?}"
        );
        assert!(
            !names.contains(&"linear"),
            "hidden built-in packages stay out of available_plugins: {names:?}"
        );
        let coding = listed
            .available_plugins
            .iter()
            .find(|entry| entry["name"] == "coding")
            .unwrap();
        assert!(
            coding["description"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "each available plugin carries its description: {coding}"
        );

        // Once installed in the Space, the package leaves available_plugins.
        state.plugins.push(neha_record::state::PluginView {
            plugin: Id::new(),
            name: "coding".to_owned(),
            version: Some("1.1.0".to_owned()),
            digest: "sha256:test".to_owned(),
            commit: None,
            source: crate::builtin_plugins::OFFICIAL.to_owned(),
            source_identity: None,
            enabled: true,
            servers: Vec::new(),
            skills: Vec::new(),
            mcp_outgoing_drafts: std::collections::BTreeMap::new(),
            mcp_outgoing_drafts_forced: false,
            skipped: Vec::new(),
            seq: neha::seq::Seq::from_i64(1).unwrap(),
        });
        let after_install = capabilities_snapshot(&state, acting, Some(&config));
        assert!(
            !after_install
                .available_plugins
                .iter()
                .any(|entry| entry["name"] == "coding"),
            "installed official plugins leave available_plugins"
        );
        assert_eq!(
            after_install
                .installed
                .iter()
                .map(|plugin| plugin.name.as_str())
                .collect::<Vec<_>>(),
            vec!["coding"],
            "installed plugins are listed with their components"
        );
        assert!(
            after_install.installed[0]
                .description
                .as_deref()
                .is_some_and(|text| !text.is_empty()),
            "an installed official plugin keeps its description"
        );

        // Disabling the built-in index or failing to read Deployment settings
        // fails closed to an empty list.
        let disabled = crate::config::PluginsConfig {
            builtin_index: false,
            ..Default::default()
        };
        assert!(
            capabilities_snapshot(&State::default(), acting, Some(&disabled))
                .available_plugins
                .is_empty()
        );
        assert!(
            capabilities_snapshot(&State::default(), acting, None)
                .available_plugins
                .is_empty()
        );
    }

    #[tokio::test]
    async fn management_bot_list_hides_departed_named_users() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        space
            .record(
                Id::new(),
                "management-bot-list",
                vec![
                    neha::record::EventDraft::new(
                        neha::record::EventKind::UserJoined,
                        neha::record::Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::ComputerCreated,
                        neha::record::Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/management-bot-list",
                            "name": "Management Computer",
                            "sharing": "shared",
                        }),
                    ),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::BotCreated,
                        neha::record::Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": Id::new(),
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let departed = Id::new();
        {
            // An older projection row can still name a Member who has left.
            let mut state = space.plane.state.write().unwrap();
            state.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Named {
                users: vec![departed],
            };
        }

        let state = space.plane.state.read().unwrap();
        let listed = list_bots(&state, &space.plane, owner);

        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["access"], json!({"kind": "owner_only"}));
        assert!(!listed[0].to_string().contains(&departed.to_string()));
    }

    #[tokio::test]
    async fn management_computer_list_carries_owner_update_state() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        space
            .record(
                Id::new(),
                "management-computer-list",
                vec![neha::record::EventDraft::new(
                    neha::record::EventKind::ComputerCreated,
                    neha::record::Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "/home/ada/neha",
                        "name": "Listed",
                        "sharing": "shared",
                    }),
                )],
                json!({}),
            )
            .await;
        let (frames, _incoming) = tokio::sync::mpsc::channel(8);
        let _link = space.plane.links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            27,
            None,
        );
        let mut run = crate::commands::fixtures::run_view(None);
        run.acting = owner;
        let listed = {
            let state = space.plane.state.read().unwrap();
            list_computers(&state, &space.plane, owner, &run)
        };
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["name"], json!("Listed"));
        assert_eq!(listed[0]["update_status"], json!("update_available"));
        assert_eq!(
            listed[0]["missing_capabilities"],
            json!(["remote_update", "document_engine"])
        );
        assert_eq!(
            listed[0]["update_target_version"],
            json!(neha::build_info::APP_VERSION)
        );
    }
    #[tokio::test]
    async fn management_windows_computer_lists_desktop_session_and_app_control_reason() {
        use neha_computer::channel::{PlatformOs, PlatformPermission};

        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        space
            .record(
                Id::new(),
                "management-windows-computer-list",
                vec![neha::record::EventDraft::new(
                    neha::record::EventKind::ComputerCreated,
                    neha::record::Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "C:\\Users\\ada\\neha",
                        "name": "Windows PC",
                        "sharing": "shared",
                    }),
                )],
                json!({}),
            )
            .await;
        let mut attended = crate::commands::fixtures::run_view(None);
        attended.acting = owner;
        let mut unattended = attended.clone();
        unattended.id = Id::new();
        unattended.origin = neha::record::RunOrigin::Automation;
        let mut subagent = attended.clone();
        subagent.id = Id::new();
        subagent.subagent = Some(Id::new());
        {
            let mut state = space.plane.state.write().unwrap();
            state.insert_attended_run(attended.id);
            state.insert_labs_override(
                (
                    neha::flags::LabsScope::User,
                    Some(owner),
                    "local_app_control".to_owned(),
                ),
                neha_record::state::LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
        }
        let (frames, _incoming) = tokio::sync::mpsc::channel(8);
        let link = space.plane.links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities {
                path_style: neha::folder::PathStyle::Windows,
                ..crate::computer_link::AccessCapabilities::SUPPORTED
            },
            None,
            None,
            crate::computer_link::ScreenDeclaration {
                has_app_driver: true,
                os: Some(PlatformOs::Windows),
                permissions: vec![PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "denied".to_owned(),
                }],
                ..crate::computer_link::ScreenDeclaration::default()
            },
            27,
            None,
        );
        let listed = {
            let state = space.plane.state.read().unwrap();
            list_computers(&state, &space.plane, owner, &attended)
        };
        assert_eq!(
            listed[0]["permissions"],
            json!([{"kind": "desktop_session", "state": "locked"}])
        );
        assert_eq!(listed[0]["app_control"], json!(false));
        assert_eq!(listed[0]["app_control_reason"], json!("desktop_locked"));

        // Unlocking restores app control on the same connection, and the
        // capability and its reason never contradict each other.
        space.plane.links.update_permissions(
            &link,
            vec![PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "granted".to_owned(),
            }],
            Some(neha::computer::DesktopPowerState {
                keep_awake: true,
                prevent_auto_lock: true,
            }),
        );
        let listed = {
            let state = space.plane.state.read().unwrap();
            list_computers(&state, &space.plane, owner, &attended)
        };
        assert_eq!(
            listed[0]["permissions"],
            json!([{"kind": "desktop_session", "state": "unlocked"}])
        );
        assert_eq!(
            listed[0]["desktop_power"],
            json!({"keep_awake": true, "prevent_auto_lock": true})
        );
        assert_eq!(listed[0]["app_control"], json!(true));
        assert!(listed[0].get("app_control_reason").is_none());

        // Another reader of a shared Bot never sees the owner's power tiers.
        let other = Id::new();
        let other_view = crate::commands::computer_views::viewed_computer_for(
            &space.plane.state.read().unwrap().computers[&computer],
            &space.plane.runtime,
            &space.plane.links,
            &space.plane.ssh,
            None,
            None,
            owner,
            other,
        );
        assert!(other_view.desktop_power.is_none());

        // The Labs flag gates app control even while the desktop is unlocked.
        {
            let mut state = space.plane.state.write().unwrap();
            state.remove_labs_override(&(
                neha::flags::LabsScope::User,
                Some(owner),
                "local_app_control".to_owned(),
            ));
        }
        let listed = {
            let state = space.plane.state.read().unwrap();
            list_computers(&state, &space.plane, owner, &attended)
        };
        assert_eq!(listed[0]["app_control"], json!(false));
        assert_eq!(listed[0]["app_control_reason"], json!("feature_disabled"));
        assert_eq!(
            listed[0]["permissions"],
            json!([{"kind": "desktop_session", "state": "unlocked"}])
        );
        {
            let mut state = space.plane.state.write().unwrap();
            state.insert_labs_override(
                (
                    neha::flags::LabsScope::User,
                    Some(owner),
                    "local_app_control".to_owned(),
                ),
                neha_record::state::LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 2,
                },
            );
        }

        // Unattended and subagent Runs never receive app control.
        let listed = {
            let state = space.plane.state.read().unwrap();
            list_computers(&state, &space.plane, owner, &unattended)
        };
        assert_eq!(listed[0]["app_control"], json!(false));
        assert_eq!(listed[0]["app_control_reason"], json!("unattended"));
        let listed = {
            let state = space.plane.state.read().unwrap();
            list_computers(&state, &space.plane, owner, &subagent)
        };
        assert_eq!(listed[0]["app_control"], json!(false));
        assert_eq!(listed[0]["app_control_reason"], json!("subagent"));

        // An offline Windows Computer keeps its raw observation and reports
        // offline instead of inventing a lock state.
        space.plane.links.disconnect(&link);
        let listed = {
            let state = space.plane.state.read().unwrap();
            list_computers(&state, &space.plane, owner, &attended)
        };
        assert_eq!(listed[0]["permissions"], json!([]));
        assert_eq!(listed[0]["app_control"], json!(false));
        assert_eq!(listed[0]["app_control_reason"], json!("offline"));

        // A Windows Computer without an app driver is unsupported, not
        // unlocked: its raw permissions stay untouched.
        let (frames, _incoming) = tokio::sync::mpsc::channel(8);
        let _no_driver = space.plane.links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities {
                path_style: neha::folder::PathStyle::Windows,
                ..crate::computer_link::AccessCapabilities::SUPPORTED
            },
            None,
            None,
            crate::computer_link::ScreenDeclaration {
                has_app_driver: false,
                os: Some(PlatformOs::Windows),
                ..crate::computer_link::ScreenDeclaration::default()
            },
            27,
            None,
        );
        let listed = {
            let state = space.plane.state.read().unwrap();
            list_computers(&state, &space.plane, owner, &attended)
        };
        assert_eq!(listed[0]["permissions"], json!([]));
        assert_eq!(listed[0]["app_control"], json!(false));
        assert_eq!(listed[0]["app_control_reason"], json!("unsupported"));
    }

    #[test]
    fn bot_update_watch_timeout_reports_live_stage_and_progress() {
        use neha::computer::{ComputerUpdateCapability, ComputerUpdateProgress, UpdateStage};
        use neha_computer::channel::{CHANNEL_VERSION, HostFrame};

        let links = crate::computer_link::ComputerLinks::new();
        let computer = Id::new();
        let (frames, _incoming) = tokio::sync::mpsc::channel(8);
        let _link = links.connect_with_hello(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            CHANNEL_VERSION,
            None,
            crate::computer_link::HelloMetadata {
                app_version: Some("2026.11.1".to_owned()),
                build_id: None,
                target_triple: None,
                update_capability: Some(ComputerUpdateCapability::OneClick),
                reported_channel_version: None,
                capabilities: Vec::new(),
                ..crate::computer_link::HelloMetadata::default()
            },
        );
        links
            .dispatch_update(
                computer,
                HostFrame::ApplyUpdate {
                    request_id: "update-watch".to_owned(),
                    target_version: neha::build_info::APP_VERSION.to_owned(),
                    target_build_id: None,
                    manifest_path: "/api/computer/update/manifest".to_owned(),
                    expected_sha256: None,
                    desktop_feed_ticket: None,
                    install_when_ready: false,
                },
            )
            .expect("the online Computer accepts the update");
        links.report_update_progress(
            computer,
            "update-watch",
            ComputerUpdateProgress {
                stage: UpdateStage::Downloading,
                progress_pct: Some(42),
                message: Some("fetching the package".to_owned()),
            },
        );

        let receipt = in_progress_update_receipt(
            json!({"id": computer, "name": "Laptop"}),
            "Laptop",
            &links,
            computer,
        );
        assert_eq!(receipt["update"], json!("in_progress"));
        assert_eq!(receipt["stage"], json!("downloading"));
        assert_eq!(receipt["progress_pct"], json!(42));
        assert_eq!(
            receipt["target_version"],
            json!(neha::build_info::APP_VERSION)
        );
        assert_eq!(receipt["detail"], json!("fetching the package"));
        assert!(
            receipt["message"]
                .as_str()
                .is_some_and(|message| message.contains("Laptop")),
            "{}",
            receipt["message"]
        );
    }

    #[test]
    fn in_progress_update_receipt_without_a_tracked_update_reports_no_stage() {
        let links = crate::computer_link::ComputerLinks::new();
        let computer = Id::new();
        let receipt = in_progress_update_receipt(
            json!({"id": computer, "name": "Laptop"}),
            "Laptop",
            &links,
            computer,
        );
        assert_eq!(receipt["update"], json!("in_progress"));
        assert_eq!(receipt["stage"], serde_json::Value::Null);
        assert_eq!(receipt["progress_pct"], serde_json::Value::Null);
        assert_eq!(receipt["target_version"], serde_json::Value::Null);
        assert_eq!(receipt["detail"], serde_json::Value::Null);
        assert!(
            receipt["message"]
                .as_str()
                .is_some_and(|message| message.contains("Laptop")),
            "{}",
            receipt["message"]
        );
    }
}
