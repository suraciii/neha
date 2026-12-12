//! Space management Bot tools backed by the real command handlers.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::{GroupMemberRef, GroupPrincipal, McpScope, RunStatus, SkillLibrary};
use neha::surface::{BotCreate, BotUpdate, GroupCreate};
use neha_loop::tools::{SpaceManagementCall, is_space_management_read};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bot::run::RunLog;
use crate::commands::plane::CommandPlane;
use crate::error::ApiError;
use crate::state::State;

use crate::commands::viewed_computer;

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
    if is_space_management_read(tool_name(&call)) {
        return read(plane, log, call);
    }
    let _management = plane.locks.management().await;
    check_authority(log)?;
    let command = Id::from_deterministic(0, &[b"space-tool", action.as_uuid().as_bytes()]);
    let fingerprint = tool_fingerprint(&call);
    let account = plane.acting_account(log.acting)?;
    let mut context = plane.context(action);
    // The handler is called under the lock this tool already holds.
    context.management_held = true;
    // Every write below passes the same first-layer admission as the command
    // surface; the dispatched action already checked the acting Member.
    crate::commands::admit_write_gate(&context, log.acting, true, false).await?;
    let outcome = match call {
        SpaceManagementCall::CreateBot(arguments) => {
            crate::bot::commands::bots::bot_create(
                &context,
                &account,
                command,
                fingerprint,
                BotCreate {
                    name: arguments.name,
                    computer: arguments.computer,
                    thinking: arguments.thinking,
                    model: arguments.model,
                    picture: None,
                    instructions: None,
                },
            )
            .await?
        }
        SpaceManagementCall::UpdateBot(arguments) => {
            crate::bot::commands::bots::bot_update(
                &context,
                &account,
                command,
                fingerprint,
                BotUpdate {
                    picture: None,
                    bot: arguments.bot,
                    computer: None,
                    name: arguments.name,
                    full_access: None,
                    full_access_consent: None,
                    grants: None,
                    grant_add: None,
                    read_grants: None,
                    read_grant_add: None,
                    read_grant_remove: None,
                    grant_remove: None,
                    model: arguments.model,
                    thinking: arguments.thinking,
                    reset_model: false,
                    reset_thinking: false,
                    response_mode: None,
                    manage_bots: None,
                    instructions: arguments.instructions,
                    clear_instructions: arguments.clear_instructions,
                },
            )
            .await?
        }
        SpaceManagementCall::DeleteBot { bot } => {
            if bot == log.bot {
                return Err(ApiError::invalid_argument(
                    "a Bot cannot delete the Bot running this call",
                ));
            }
            crate::bot::commands::bots::bot_delete(&context, &account, command, fingerprint, bot)
                .await?
        }
        SpaceManagementCall::CreateGroup(arguments) => {
            crate::commands::group_create(
                &context,
                &account,
                command,
                fingerprint,
                GroupCreate {
                    name: arguments.name,
                    users: arguments.users,
                    bots: arguments.bots,
                    public: arguments.public,
                },
            )
            .await?
        }
        SpaceManagementCall::AddGroupMember(arguments) => {
            crate::commands::group_member_add(
                &context,
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.member,
            )
            .await?
        }
        SpaceManagementCall::RemoveGroupMember(arguments) => {
            crate::commands::group_member_remove(
                &context,
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.member,
            )
            .await?
        }
        SpaceManagementCall::SetGroupGrant(arguments) => {
            crate::commands::group_grant_set(
                &context,
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.principal,
                arguments.role,
            )
            .await?
        }
        SpaceManagementCall::RevokeGroupGrant(arguments) => {
            crate::commands::group_grant_revoke(
                &context,
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.principal,
            )
            .await?
        }
        SpaceManagementCall::SubscribeGroupBot(arguments) => {
            crate::commands::group_bot_subscribe(
                &context,
                &account,
                command,
                fingerprint,
                arguments.group,
                arguments.bot,
                arguments.subscription,
            )
            .await?
        }
        SpaceManagementCall::ListBots
        | SpaceManagementCall::ListComputers
        | SpaceManagementCall::ListGroups
        | SpaceManagementCall::ListCapabilities => {
            return Err(ApiError::internal(
                "a read call reached the write dispatcher",
            ));
        }
    };
    Ok(outcome.result)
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
    if run.bot != log.bot || run.acting != log.acting || !state.manages_space(run.bot, run.acting) {
        return Err(ApiError::forbidden(
            "this Run cannot manage the acting User's Space",
        ));
    }
    Ok(())
}

/// Returns the digest of one management call, stable across a replay.
pub(crate) fn tool_fingerprint(call: &SpaceManagementCall) -> String {
    let bytes = serde_json::to_vec(call).unwrap_or_default();
    let digest = Sha256::digest(bytes);
    format!("v1:{}", URL_SAFE_NO_PAD.encode(digest))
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

fn tool_name(call: &SpaceManagementCall) -> &'static str {
    match call {
        SpaceManagementCall::ListBots => neha_loop::tools::SPACE_LIST_BOTS,
        SpaceManagementCall::ListComputers => neha_loop::tools::SPACE_LIST_COMPUTERS,
        SpaceManagementCall::ListGroups => neha_loop::tools::SPACE_LIST_GROUPS,
        SpaceManagementCall::ListCapabilities => neha_loop::tools::SPACE_LIST_CAPABILITIES,
        SpaceManagementCall::CreateBot(_) => neha_loop::tools::SPACE_CREATE_BOT,
        SpaceManagementCall::UpdateBot(_) => neha_loop::tools::SPACE_UPDATE_BOT,
        SpaceManagementCall::DeleteBot { .. } => neha_loop::tools::SPACE_DELETE_BOT,
        SpaceManagementCall::CreateGroup(_) => neha_loop::tools::SPACE_CREATE_GROUP,
        SpaceManagementCall::AddGroupMember(_) => neha_loop::tools::SPACE_ADD_GROUP_MEMBER,
        SpaceManagementCall::RemoveGroupMember(_) => neha_loop::tools::SPACE_REMOVE_GROUP_MEMBER,
        SpaceManagementCall::SetGroupGrant(_) => neha_loop::tools::SPACE_SET_GROUP_GRANT,
        SpaceManagementCall::RevokeGroupGrant(_) => neha_loop::tools::SPACE_REVOKE_GROUP_GRANT,
        SpaceManagementCall::SubscribeGroupBot(_) => neha_loop::tools::SPACE_SUBSCRIBE_GROUP_BOT,
    }
}

fn read(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    call: SpaceManagementCall,
) -> Result<Value, ApiError> {
    let state = plane
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    // The check and the answer read the same snapshot.
    check_authority_state(&state, log)?;
    match call {
        SpaceManagementCall::ListBots => Ok(json!({"bots": list_bots(&state, plane, log.acting)})),
        SpaceManagementCall::ListComputers => {
            Ok(json!({"computers": list_computers(&state, plane, log.acting)}))
        }
        SpaceManagementCall::ListGroups => Ok(json!({
            "groups": state
                .group_order
                .iter()
                .filter_map(|group| state.reads_group(*group, log.acting))
                .cloned()
                .collect::<Vec<_>>()
        })),
        SpaceManagementCall::ListCapabilities => Ok(list_capabilities(&state, log)),
        _ => Err(ApiError::internal(
            "a write call reached the read dispatcher",
        )),
    }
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
                "owner": bot.owner,
                "is_primary": primary == Some(bot.id),
                "manage_bots": bot.manage_bots,
                "computer": bot.computer,
                "computer_online": online,
                "model": bot.model.or_else(|| state.default_model().map(|model| model.id)),
                "thinking": bot.thinking,
                "access": bot.access,
                "instructions": bot.instructions,
                "skills": skills,
                "mcp_servers": mcps,
                "status": status,
            })
        })
        .collect()
}

fn list_computers(state: &State, plane: &CommandPlane, acting: Id) -> Vec<Value> {
    let mut computers = state
        .computers
        .values()
        .filter(|computer| computer.owner == acting)
        .collect::<Vec<_>>();
    computers.sort_by_key(|computer| computer.id);
    computers
        .into_iter()
        .map(|computer| {
            serde_json::to_value(viewed_computer(
                computer,
                &plane.runtime,
                &plane.links,
                &plane.ssh,
                plane.worker_runtime.as_deref(),
                plane.compute_meter.as_ref(),
            ))
            .unwrap_or(Value::Null)
        })
        .collect()
}

fn list_capabilities(state: &State, log: &RunLog<'_>) -> Value {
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
                        .is_some_and(|owner| owner.owner == log.acting)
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
                || (server.scope == McpScope::User && server.user == Some(log.acting))
        })
        .filter(|server| state.plugin_offers(server.plugin))
        .map(|server| json!({"id": server.server, "name": server.name, "scope": server.scope}))
        .collect::<Vec<_>>();
    json!({"models": models, "skills": skills, "mcp_servers": mcps})
}

/// Returns a member's stable display name for an Approval summary.
fn member_name(state: &State, acting: Id, member: GroupMemberRef) -> String {
    match member {
        GroupMemberRef::User { id } => state
            .users
            .get(&id)
            .map_or_else(|| id.to_string(), |user| user.display_name.clone()),
        // A Bot the acting User cannot use keeps its identifier: the card must
        // not name an object that User cannot read.
        GroupMemberRef::Bot { id } => state
            .bots
            .get(&id)
            .filter(|bot| bot.access.allows(bot.owner, acting))
            .map_or_else(|| id.to_string(), |bot| bot.name.clone()),
    }
}

/// Returns a principal's stable display name for an Approval summary.
fn principal_name(state: &State, acting: Id, principal: GroupPrincipal) -> String {
    match principal {
        GroupPrincipal::User { id } => member_name(state, acting, GroupMemberRef::User { id }),
        GroupPrincipal::Bot { id } => member_name(state, acting, GroupMemberRef::Bot { id }),
        GroupPrincipal::Everyone => "Everyone".to_owned(),
    }
}

/// Reads names for a management Approval without exposing private content.
///
/// A Bot or Group the acting User does not own or manage contributes no name:
/// the Approval must not tell a reader about an object it cannot see.
pub(crate) fn summary_names(
    state: &State,
    acting: Id,
    tool: &str,
    arguments: &Value,
) -> (Option<String>, Option<String>) {
    let id = |field: &str| {
        arguments
            .get(field)
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<Id>().ok())
    };
    match tool {
        neha_loop::tools::SPACE_UPDATE_BOT | neha_loop::tools::SPACE_DELETE_BOT => {
            let bot = id("bot")
                .and_then(|bot| state.bots.get(&bot))
                .filter(|bot| bot.owner == acting);
            (bot.map(|bot| bot.name.clone()), None)
        }
        neha_loop::tools::SPACE_ADD_GROUP_MEMBER | neha_loop::tools::SPACE_REMOVE_GROUP_MEMBER => {
            let group = id("group")
                .and_then(|group| state.groups.get(&group))
                .filter(|group| manages_group(state, group.id, acting));
            let Some(group) = group else {
                return (None, None);
            };
            let member = arguments
                .get("member")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok());
            let name = group.name.clone();
            (
                Some(name),
                member.map(|member| member_name(state, acting, member)),
            )
        }
        neha_loop::tools::SPACE_SET_GROUP_GRANT | neha_loop::tools::SPACE_REVOKE_GROUP_GRANT => {
            let group = id("group")
                .and_then(|group| state.groups.get(&group))
                .filter(|group| manages_group(state, group.id, acting));
            let Some(group) = group else {
                return (None, None);
            };
            let principal = arguments
                .get("principal")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok());
            let name = group.name.clone();
            (
                Some(name),
                principal.map(|principal| principal_name(state, acting, principal)),
            )
        }
        neha_loop::tools::SPACE_SUBSCRIBE_GROUP_BOT => {
            let group = id("group")
                .and_then(|group| state.groups.get(&group))
                .filter(|group| manages_group(state, group.id, acting));
            let Some(group) = group else {
                return (None, None);
            };
            let bot = id("bot")
                .and_then(|bot| state.bots.get(&bot))
                .filter(|bot| bot.access.allows(bot.owner, acting));
            let name = group.name.clone();
            (Some(name), bot.map(|bot| bot.name.clone()))
        }
        _ => (None, None),
    }
}

/// Returns whether the acting User manages a Group.
fn manages_group(state: &State, group: Id, acting: Id) -> bool {
    state
        .group_role(group, acting)
        .is_some_and(|role| role.includes(neha::record::GroupRole::Manage))
}
