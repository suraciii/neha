//! Space management Bot tools backed by the real command handlers.

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope};
use neha::record::{GroupMemberRef, GroupPrincipal, McpScope, RunStatus, SkillLibrary};
use neha::surface::{BotCreate, BotUpdate, GroupCreate};
use neha_loop::tools::{SpaceManagementCall, is_space_management_read};
use serde_json::{Value, json};

use crate::commands::plane::CommandPlane;
use crate::runs::RunLog;
use crate::server::ApiError;
use crate::state::State;

use super::computers::viewed_computer;
use super::store_error;

/// Serves one management call after rechecking the Run's current authority.
pub(crate) async fn tool(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    action: Id,
    call: SpaceManagementCall,
) -> Result<Value, ApiError> {
    {
        let state = log
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let run = state
            .runs
            .get(&log.run)
            .ok_or_else(|| ApiError::internal("the run is gone"))?;
        if run.bot != log.bot
            || run.acting != log.acting
            || !state.manages_space(run.bot, run.acting)
        {
            return Err(ApiError::forbidden(
                "this Run cannot manage the acting User's Space",
            ));
        }
    }
    let command = Id::from_deterministic(0, &[b"space-tool", action.as_uuid().as_bytes()]);
    let fingerprint = format!("space-tool:{command}");
    if let Some(record) = log.store.command(command).await.map_err(store_error)? {
        return record.result.ok_or_else(|| {
            ApiError::internal("the Space management command has no recorded result")
        });
    }
    if is_space_management_read(tool_name(&call)) {
        return read(plane, log, call);
    }
    let account = plane.acting_account(log.acting)?;
    let context = plane.context(action);
    let outcome = match call {
        SpaceManagementCall::CreateBot(arguments) => {
            super::bots::bot_create(
                &context,
                &account,
                command,
                fingerprint,
                BotCreate {
                    name: arguments.name,
                    computer: None,
                    thinking: arguments.thinking,
                    model: arguments.model,
                    picture: None,
                },
            )
            .await?
        }
        SpaceManagementCall::UpdateBot(arguments) => {
            super::bots::bot_update(
                &context,
                &account,
                command,
                fingerprint,
                BotUpdate {
                    bot: arguments.bot,
                    name: arguments.name,
                    full_access: None,
                    full_access_consent: None,
                    grants: None,
                    grant_add: None,
                    grant_remove: None,
                    model: arguments.model,
                    thinking: arguments.thinking,
                    reset_model: false,
                    reset_thinking: false,
                    response_mode: None,
                    manage_bots: None,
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
            super::bots::bot_delete(&context, &account, command, fingerprint, bot).await?
        }
        SpaceManagementCall::CreateGroup(arguments) => {
            super::chats::group_create(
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
            super::chats::group_member_add(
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
            super::chats::group_member_remove(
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
            super::chats::group_grant_set(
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
            super::chats::group_grant_revoke(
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
            super::chats::group_bot_subscribe(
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
    for event in &outcome.events {
        let _ = plane.events.send(event.clone());
    }
    Ok(outcome.result)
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
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?;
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
                viewed_computer(computer, &plane.links, plane.worker_runtime.as_deref()).online
            });
            let status = state
                .runs
                .values()
                .filter(|run| run.bot == bot.id)
                .filter(|run| {
                    matches!(
                        run.status,
                        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                    )
                })
                .max_by_key(|run| run.seq)
                .map_or("idle", |run| match run.status {
                    RunStatus::Waiting => "waiting",
                    _ => "working",
                });
            let owner_rules = state
                .active_memories_of(bot.id)
                .into_iter()
                .filter(|memory| {
                    memory.kind == MemoryKind::Rule && memory.scope == MemoryScope::Owner
                })
                .map(|memory| json!({"kind": memory.kind, "text": memory.text}))
                .collect::<Vec<_>>();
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
                "is_primary": state.primary_bot(acting) == Some(bot.id),
                "manage_bots": bot.manage_bots,
                "computer": bot.computer,
                "computer_online": online,
                "model": bot.model.or_else(|| state.default_model().map(|model| model.id)),
                "thinking": bot.thinking,
                "access": bot.access,
                "owner_rules": owner_rules,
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
                &plane.links,
                plane.worker_runtime.as_deref(),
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
    let plugins = state
        .plugins
        .iter()
        .map(|plugin| json!({"id": plugin.plugin, "name": plugin.name, "version": plugin.version, "enabled": plugin.enabled}))
        .collect::<Vec<_>>();
    json!({"models": models, "skills": skills, "mcp_servers": mcps, "plugins": plugins})
}

/// Returns a member's stable display name for an Approval summary.
fn member_name(state: &State, member: GroupMemberRef) -> String {
    match member {
        GroupMemberRef::User { id } => state
            .users
            .get(&id)
            .map_or_else(|| id.to_string(), |user| user.display_name.clone()),
        GroupMemberRef::Bot { id } => state
            .bots
            .get(&id)
            .map_or_else(|| id.to_string(), |bot| bot.name.clone()),
    }
}

/// Returns a principal's stable display name for an Approval summary.
fn principal_name(state: &State, principal: GroupPrincipal) -> String {
    match principal {
        GroupPrincipal::User { id } => member_name(state, GroupMemberRef::User { id }),
        GroupPrincipal::Bot { id } => member_name(state, GroupMemberRef::Bot { id }),
        GroupPrincipal::Everyone => "Everyone".to_owned(),
    }
}

/// Reads names for a management Approval without exposing private content.
pub(crate) fn summary_names(
    state: &State,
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
            let bot = id("bot").and_then(|bot| state.bots.get(&bot));
            (bot.map(|bot| bot.name.clone()), None)
        }
        neha_loop::tools::SPACE_ADD_GROUP_MEMBER | neha_loop::tools::SPACE_REMOVE_GROUP_MEMBER => {
            let member = arguments
                .get("member")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok());
            let group = id("group").and_then(|group| state.groups.get(&group));
            (
                group.map(|group| group.name.clone()),
                member.map(|member| member_name(state, member)),
            )
        }
        neha_loop::tools::SPACE_SET_GROUP_GRANT | neha_loop::tools::SPACE_REVOKE_GROUP_GRANT => {
            let principal = arguments
                .get("principal")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok());
            let group = id("group").and_then(|group| state.groups.get(&group));
            (
                group.map(|group| group.name.clone()),
                principal.map(|principal| principal_name(state, principal)),
            )
        }
        neha_loop::tools::SPACE_SUBSCRIBE_GROUP_BOT => {
            let group = id("group").and_then(|group| state.groups.get(&group));
            let bot = id("bot").and_then(|bot| state.bots.get(&bot));
            (
                group.map(|group| group.name.clone()),
                bot.map(|bot| bot.name.clone()),
            )
        }
        _ => (None, None),
    }
}
