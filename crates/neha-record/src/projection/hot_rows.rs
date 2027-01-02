//! Hot-table projection rows: Class A configuration and entity
//! collections, the active Run lane, and its side tables.

use std::collections::BTreeMap;

use neha::id::Id;
use neha::seq::Seq;
use serde::Serialize;

use super::{
    ProjectionMaterializeError, ProjectionMutation, ProjectionRow, ProjectionRowKey,
    ProjectionTable, ProjectionValue, encode_json, encode_sorted_json, scalar_str,
};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BotRow {
    pub bot_id: String,
    pub owner_id: String,
    pub access_json: String,
    pub manage_bots: i64,
    pub name: String,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub workspace_dir: Option<String>,
    pub computer_id: String,
    pub chat_id: String,
    pub created: i64,
    pub full_access: i64,
    pub grants_json: String,
    pub read_grants_json: String,
    pub computer_access_json: String,
    pub thinking: Option<String>,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    pub skills_json: String,
    pub mcps_json: String,
    pub picture_json: Option<String>,
    pub response_mode: String,
    pub starter_prompts_json: Option<String>,
}
projection_row!(
    BotRow,
    Bots,
    BotUpsert,
    [
        bot_id,
        owner_id,
        access_json,
        manage_bots,
        name,
        description,
        instructions,
        workspace_dir,
        computer_id,
        chat_id,
        created,
        full_access,
        grants_json,
        read_grants_json,
        computer_access_json,
        thinking,
        model_id,
        model_name,
        skills_json,
        mcps_json,
        picture_json,
        response_mode,
        starter_prompts_json
    ]
);

impl BotRow {
    pub fn from_view(view: &crate::state::BotView) -> Result<Self, ProjectionMaterializeError> {
        let sorted_computer_access: BTreeMap<&Id, &crate::state::ComputerAccess> =
            view.computer_access.iter().collect();
        Ok(Self {
            bot_id: view.id.to_string(),
            owner_id: view.owner.to_string(),
            access_json: encode_json(&view.access)?,
            manage_bots: i64::from(view.manage_bots),
            name: view.name.clone(),
            description: view.description.clone(),
            instructions: view.instructions.clone(),
            workspace_dir: view.working_dir.clone(),
            computer_id: view.computer.to_string(),
            chat_id: view.chat.to_string(),
            created: view.created.as_microseconds(),
            full_access: i64::from(view.full_access),
            grants_json: encode_json(&view.grants)?,
            read_grants_json: encode_json(&view.read_grants)?,
            computer_access_json: encode_json(&sorted_computer_access)?,
            thinking: view.thinking.as_ref().map(scalar_str).transpose()?,
            model_id: view.model.map(|id| id.to_string()),
            model_name: view.model_name.clone(),
            skills_json: encode_json(&view.skills)?,
            mcps_json: encode_json(&view.mcps)?,
            picture_json: view.picture.as_ref().map(encode_json).transpose()?,
            response_mode: scalar_str(&view.response_mode)?,
            starter_prompts_json: if view.starter_prompts.is_empty() {
                None
            } else {
                Some(encode_json(&view.starter_prompts)?)
            },
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ComputerRow {
    pub computer_id: String,
    pub owner_id: String,
    pub kind: String,
    pub workspace: Option<String>,
    pub name: String,
    pub sharing: String,
    pub is_space: i64,
    pub ssh_json: Option<String>,
    pub execution_policy: Option<String>,
    pub screen_geometry: Option<String>,
    pub update_policy: Option<String>,
    pub app_grants_json: Option<String>,
    pub require_foreground_consent: Option<i64>,
}
projection_row!(
    ComputerRow,
    Computers,
    ComputerUpsert,
    [
        computer_id,
        owner_id,
        kind,
        workspace,
        name,
        sharing,
        is_space,
        ssh_json,
        execution_policy,
        screen_geometry,
        update_policy,
        app_grants_json,
        require_foreground_consent
    ]
);

impl ComputerRow {
    pub fn from_view(
        view: &crate::state::ComputerView,
    ) -> Result<Self, ProjectionMaterializeError> {
        let workspace =
            matches!(view.kind.as_str(), "local" | "ssh").then(|| view.working_dir.clone());
        Ok(Self {
            computer_id: view.id.to_string(),
            owner_id: view.owner.to_string(),
            kind: view.kind.clone(),
            workspace,
            name: view.name.clone(),
            sharing: scalar_str(&view.sharing)?,
            is_space: i64::from(view.space),
            ssh_json: view.ssh.as_ref().map(encode_json).transpose()?,
            execution_policy: view.execution_policy.as_ref().map(scalar_str).transpose()?,
            screen_geometry: view.screen_geometry.as_ref().map(scalar_str).transpose()?,
            update_policy: view.update_policy.as_ref().map(scalar_str).transpose()?,
            app_grants_json: if view.app_grants.is_empty() {
                None
            } else {
                Some(encode_json(&view.app_grants)?)
            },
            require_foreground_consent: view.require_foreground_consent.map(i64::from),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ComputerGrantRow {
    pub computer_id: String,
    pub bot_id: String,
}
projection_row!(
    ComputerGrantRow,
    ComputerGrants,
    ComputerGrantUpsert,
    [computer_id, bot_id]
);

impl ComputerGrantRow {
    pub fn from_pair(computer: Id, bot: Id) -> Self {
        Self {
            computer_id: computer.to_string(),
            bot_id: bot.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ChatRow {
    pub chat_id: String,
    pub owner_id: String,
    pub bot_id: String,
    pub status: String,
    pub active_run_id: Option<String>,
    pub plan_json: Option<String>,
    pub work_plan_json: Option<String>,
    pub work_plan_updated_at: Option<i64>,
    pub waiting_json: Option<String>,
    pub failed: i64,
}
projection_row!(
    ChatRow,
    Chats,
    ChatUpsert,
    [
        chat_id,
        owner_id,
        bot_id,
        status,
        active_run_id,
        plan_json,
        work_plan_json,
        work_plan_updated_at,
        waiting_json,
        failed
    ]
);

impl ChatRow {
    pub fn from_view(
        view: &crate::state::ChatView,
        failed: bool,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            chat_id: view.id.to_string(),
            owner_id: view.owner.to_string(),
            bot_id: view.bot.to_string(),
            status: scalar_str(&view.status)?,
            active_run_id: view.active_run.map(|id| id.to_string()),
            plan_json: view.plan.as_ref().map(encode_json).transpose()?,
            work_plan_json: view
                .work_plan
                .as_ref()
                .map(|plan| encode_json(&plan.entries))
                .transpose()?,
            work_plan_updated_at: view
                .work_plan
                .as_ref()
                .map(|plan| plan.updated_at.as_microseconds()),
            waiting_json: view.waiting.as_ref().map(encode_json).transpose()?,
            failed: i64::from(failed),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GroupRow {
    pub group_id: String,
    pub owner_id: String,
    pub name: String,
    pub description: Option<String>,
    pub created: i64,
    pub everyone_role: Option<String>,
    pub status: String,
    pub active_runs_json: String,
    pub deleted_bots_json: String,
    pub board_id: Option<String>,
    pub canvas_json: Option<String>,
    pub failed: i64,
    pub archived: i64,
}
projection_row!(
    GroupRow,
    Groups,
    GroupUpsert,
    [
        group_id,
        owner_id,
        name,
        description,
        created,
        everyone_role,
        status,
        active_runs_json,
        deleted_bots_json,
        board_id,
        canvas_json,
        failed,
        archived
    ]
);

impl GroupRow {
    pub fn from_view(
        view: &crate::state::GroupView,
        failed: bool,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            group_id: view.id.to_string(),
            owner_id: view.owner.to_string(),
            name: view.name.clone(),
            description: view.description.clone(),
            created: view.created.as_microseconds(),
            everyone_role: view.everyone.as_ref().map(scalar_str).transpose()?,
            status: scalar_str(&view.status)?,
            active_runs_json: encode_json(&view.active_runs)?,
            deleted_bots_json: encode_json(&view.deleted_bots)?,
            board_id: view.board_id.map(|id| id.to_string()),
            canvas_json: view.canvas.as_ref().map(encode_json).transpose()?,
            failed: i64::from(failed),
            archived: i64::from(view.archived),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GroupMemberRow {
    pub group_id: String,
    pub member_kind: String,
    pub member_id: String,
    pub role: String,
    pub added_by: Option<String>,
    pub subscription: Option<String>,
    pub ordinal: i64,
}
projection_row!(
    GroupMemberRow,
    GroupMembers,
    GroupMemberUpsert,
    [
        group_id,
        member_kind,
        member_id,
        role,
        added_by,
        subscription,
        ordinal
    ]
);

impl GroupMemberRow {
    pub fn from_view(
        group_id: Id,
        member: &crate::state::GroupMemberView,
        ordinal: usize,
    ) -> Result<Self, ProjectionMaterializeError> {
        let ordinal = i64::try_from(ordinal).map_err(|_| ProjectionMaterializeError::Integer {
            value: ordinal as u64,
        })?;
        let (member_kind, member_id) = match member.member {
            neha::record::GroupMemberRef::User { id } => ("user".to_owned(), id.to_string()),
            neha::record::GroupMemberRef::Bot { id } => ("bot".to_owned(), id.to_string()),
        };
        Ok(Self {
            group_id: group_id.to_string(),
            member_kind,
            member_id,
            role: scalar_str(&member.role)?,
            added_by: member.added_by.map(|id| id.to_string()),
            subscription: member.subscription.as_ref().map(scalar_str).transpose()?,
            ordinal,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BoardRow {
    pub board_id: String,
    pub owner_id: String,
    pub name: String,
    pub description: Option<String>,
    pub claimants_json: String,
    pub tags_json: String,
    pub created: i64,
    pub standalone: i64,
    pub everyone_role: Option<String>,
    pub archived: i64,
    pub canvas_json: Option<String>,
    pub deleted_bots_json: String,
    pub failed: i64,
}
projection_row!(
    BoardRow,
    Boards,
    BoardUpsert,
    [
        board_id,
        owner_id,
        name,
        description,
        claimants_json,
        tags_json,
        created,
        standalone,
        everyone_role,
        archived,
        canvas_json,
        deleted_bots_json,
        failed
    ]
);

impl BoardRow {
    pub fn from_view(
        view: &crate::state::BoardView,
        failed: bool,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            board_id: view.board.to_string(),
            owner_id: view.owner.to_string(),
            name: view.name.clone(),
            description: view.description.clone(),
            claimants_json: encode_json(&view.claimants)?,
            tags_json: encode_json(&view.tags)?,
            created: view.created.as_microseconds(),
            standalone: i64::from(view.standalone),
            everyone_role: view.everyone.as_ref().map(scalar_str).transpose()?,
            archived: i64::from(view.archived),
            canvas_json: view.canvas.as_ref().map(encode_json).transpose()?,
            deleted_bots_json: encode_json(&view.deleted_bots)?,
            failed: i64::from(view.standalone && failed),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BoardGrantRow {
    pub board_id: String,
    pub principal_kind: String,
    pub principal_id: String,
    pub role: String,
    pub added_by: Option<String>,
    pub subscription: Option<String>,
    pub ordinal: i64,
}
projection_row!(
    BoardGrantRow,
    BoardGrants,
    BoardGrantUpsert,
    [
        board_id,
        principal_kind,
        principal_id,
        role,
        added_by,
        subscription,
        ordinal
    ]
);

impl BoardGrantRow {
    pub fn from_view(
        board_id: Id,
        grant: &crate::state::GroupMemberView,
        ordinal: usize,
    ) -> Result<Self, ProjectionMaterializeError> {
        let ordinal = i64::try_from(ordinal).map_err(|_| ProjectionMaterializeError::Integer {
            value: ordinal as u64,
        })?;
        let (principal_kind, principal_id) = match grant.member {
            neha::record::GroupMemberRef::User { id } => ("user".to_owned(), id.to_string()),
            neha::record::GroupMemberRef::Bot { id } => ("bot".to_owned(), id.to_string()),
        };
        Ok(Self {
            board_id: board_id.to_string(),
            principal_kind,
            principal_id,
            role: scalar_str(&grant.role)?,
            added_by: grant.added_by.map(|id| id.to_string()),
            subscription: grant.subscription.as_ref().map(scalar_str).transpose()?,
            ordinal,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AutomationRow {
    pub work_id: String,
    pub bot_id: String,
    pub conversation_id: String,
    pub creator_id: String,
    pub name: String,
    pub trigger_json: String,
    pub prompt: String,
    pub prompt_author_id: Option<String>,
    pub time_zone: String,
    pub paused: i64,
    pub done: i64,
    pub next_due: Option<i64>,
    pub failures: i64,
    pub seq: i64,
    pub trigger_generation: i64,
    pub last_failed_run_id: Option<String>,
    pub fingerprint: Option<String>,
}
projection_row!(
    AutomationRow,
    Automations,
    AutomationUpsert,
    [
        work_id,
        bot_id,
        conversation_id,
        creator_id,
        name,
        trigger_json,
        prompt,
        prompt_author_id,
        time_zone,
        paused,
        done,
        next_due,
        failures,
        seq,
        trigger_generation,
        last_failed_run_id,
        fingerprint
    ]
);

impl AutomationRow {
    pub fn from_view(
        view: &crate::state::AutomationView,
    ) -> Result<Self, ProjectionMaterializeError> {
        let trigger_generation = i64::try_from(view.trigger_generation).map_err(|_| {
            ProjectionMaterializeError::Integer {
                value: view.trigger_generation,
            }
        })?;
        Ok(Self {
            work_id: view.work.to_string(),
            bot_id: view.bot.to_string(),
            conversation_id: view.conversation.to_string(),
            creator_id: view.creator.to_string(),
            name: view.name.clone(),
            trigger_json: encode_json(&view.trigger)?,
            prompt: view.prompt.clone(),
            prompt_author_id: view.prompt_author.map(|id| id.to_string()),
            time_zone: view.time_zone.clone(),
            paused: i64::from(view.paused),
            done: i64::from(view.done),
            next_due: view.next_due.map(|ts| ts.as_microseconds()),
            failures: i64::from(view.failures),
            seq: view.seq.as_i64(),
            trigger_generation,
            last_failed_run_id: view.last_failed_run.map(|id| id.to_string()),
            fingerprint: view.fingerprint.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpaceSettingsRow {
    pub singleton: String,
    pub default_thinking: Option<String>,
    pub review_model_id: Option<String>,
    pub welcome_bot_setting: Option<i64>,
    /// The SQL column name stays `standing_work_paused` for N-1 schema compatibility.
    #[serde(rename = "standing_work_paused")]
    pub automations_paused: i64,
    pub allow_personal_providers_setting: Option<i64>,
    pub web_search_json: Option<String>,
    pub desktop_quotas_json: Option<String>,
    pub limits_json: Option<String>,
    pub user_order_json: String,
    pub computer_order_json: String,
    pub group_order_json: String,
    pub updated_seq: i64,
}
projection_row!(
    SpaceSettingsRow,
    SpaceSettings,
    SpaceSettingsUpsert,
    [
        singleton,
        default_thinking,
        review_model_id,
        welcome_bot_setting,
        standing_work_paused as automations_paused,
        allow_personal_providers_setting,
        web_search_json,
        desktop_quotas_json,
        limits_json,
        user_order_json,
        computer_order_json,
        group_order_json,
        updated_seq
    ]
);

impl SpaceSettingsRow {
    pub fn from_state(
        state: &crate::state::State,
        updated_seq: Seq,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            singleton: "singleton".to_owned(),
            default_thinking: state
                .default_thinking
                .as_ref()
                .map(scalar_str)
                .transpose()?,
            review_model_id: state.review_model.map(|id| id.to_string()),
            welcome_bot_setting: state.welcome_bot_setting.map(i64::from),
            automations_paused: i64::from(state.automations_paused),
            allow_personal_providers_setting: state.allow_personal_providers_setting.map(i64::from),
            web_search_json: state
                .space_web_search
                .as_ref()
                .map(encode_json)
                .transpose()?,
            desktop_quotas_json: state.desktop_quotas.as_ref().map(encode_json).transpose()?,
            limits_json: state.space_limits.as_ref().map(encode_json).transpose()?,
            user_order_json: encode_json(&state.user_order)?,
            computer_order_json: encode_json(&state.computer_order)?,
            group_order_json: encode_json(&state.group_order)?,
            updated_seq: updated_seq.as_i64(),
        })
    }

    pub fn from_dto(
        dto: &crate::entities::dto::SpaceSettingsDto,
        updated_seq: Seq,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            singleton: "singleton".to_owned(),
            default_thinking: dto.default_thinking.as_ref().map(scalar_str).transpose()?,
            review_model_id: dto.review_model.map(|id| id.to_string()),
            welcome_bot_setting: dto.welcome_bot_setting.map(i64::from),
            automations_paused: i64::from(dto.automations_paused),
            allow_personal_providers_setting: dto.allow_personal_providers_setting.map(i64::from),
            web_search_json: dto.web_search.as_ref().map(encode_json).transpose()?,
            desktop_quotas_json: dto.desktop_quotas.as_ref().map(encode_json).transpose()?,
            limits_json: dto.limits.as_ref().map(encode_json).transpose()?,
            user_order_json: encode_json(&dto.user_order)?,
            computer_order_json: encode_json(&dto.computer_order)?,
            group_order_json: encode_json(&dto.group_order)?,
            updated_seq: updated_seq.as_i64(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpaceUserRow {
    pub user_id: String,
    pub display_name: String,
    pub role: String,
    pub authenticator: i64,
    pub updated_seq: i64,
}
projection_row!(
    SpaceUserRow,
    SpaceUsers,
    SpaceUserUpsert,
    [user_id, display_name, role, authenticator, updated_seq]
);

impl SpaceUserRow {
    pub fn from_view(
        view: &crate::state::UserView,
        updated_seq: Seq,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            user_id: view.id.to_string(),
            display_name: view.display_name.clone(),
            role: scalar_str(&view.role)?,
            authenticator: i64::from(view.authenticator),
            updated_seq: updated_seq.as_i64(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProviderRow {
    pub provider_id: String,
    pub protocol: String,
    pub base_url: String,
    pub vendor: Option<String>,
    pub metadata_vendor: Option<String>,
    pub discovery_mode: Option<String>,
    pub owner_id: Option<String>,
    pub scope: String,
    pub name: Option<String>,
    pub enabled: Option<i64>,
}
projection_row!(
    ProviderRow,
    Providers,
    ProviderUpsert,
    [
        provider_id,
        protocol,
        base_url,
        vendor,
        metadata_vendor,
        discovery_mode,
        owner_id,
        scope,
        name,
        enabled
    ]
);

impl ProviderRow {
    pub fn from_view(
        view: &crate::state::ProviderView,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            provider_id: view.id.to_string(),
            protocol: view.protocol.clone(),
            base_url: view.base_url.clone(),
            vendor: view.vendor.clone(),
            metadata_vendor: view.metadata_vendor.clone(),
            discovery_mode: view.discovery_mode.as_ref().map(scalar_str).transpose()?,
            owner_id: view.owner.map(|id| id.to_string()),
            scope: scalar_str(&view.scope)?,
            name: view.name.clone(),
            enabled: view.enabled.map(i64::from),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ModelRow {
    pub model_id: String,
    pub provider_id: String,
    pub name: String,
    pub context_limit: i64,
    pub max_output: i64,
    pub reads_images: i64,
    pub thinks: i64,
    pub tools: i64,
    pub thinking_json: Option<String>,
    pub thinking_levels_json: String,
    pub source_json: Option<String>,
    pub overrides_json: Option<String>,
    pub display_name: Option<String>,
    pub status: Option<String>,
    pub release_date: Option<String>,
    pub metadata_unavailable: Option<i64>,
    pub field_sources_json: Option<String>,
    pub pricing_json: Option<String>,
    pub scope: String,
    pub is_default: i64,
}
projection_row!(
    ModelRow,
    Models,
    ModelUpsert,
    [
        model_id,
        provider_id,
        name,
        context_limit,
        max_output,
        reads_images,
        thinks,
        tools,
        thinking_json,
        thinking_levels_json,
        source_json,
        overrides_json,
        display_name,
        status,
        release_date,
        metadata_unavailable,
        field_sources_json,
        pricing_json,
        scope,
        is_default
    ]
);

impl ModelRow {
    pub fn from_view(view: &crate::state::ModelView) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            model_id: view.id.to_string(),
            provider_id: view.provider.to_string(),
            name: view.name.clone(),
            context_limit: i64::from(view.context_limit),
            max_output: i64::from(view.max_output),
            reads_images: i64::from(view.reads_images),
            thinks: i64::from(view.thinks),
            tools: i64::from(view.tools),
            thinking_json: view.thinking.as_ref().map(encode_sorted_json).transpose()?,
            thinking_levels_json: encode_sorted_json(&view.thinking_levels)?,
            source_json: view.source.as_ref().map(encode_sorted_json).transpose()?,
            overrides_json: view
                .overrides
                .as_ref()
                .map(encode_sorted_json)
                .transpose()?,
            display_name: view.display_name.clone(),
            status: view.status.clone(),
            release_date: view.release_date.clone(),
            metadata_unavailable: view.metadata_unavailable.map(i64::from),
            field_sources_json: view
                .field_sources
                .as_ref()
                .map(encode_sorted_json)
                .transpose()?,
            pricing_json: view.pricing.as_ref().map(encode_sorted_json).transpose()?,
            scope: scalar_str(&view.scope)?,
            is_default: i64::from(view.is_default),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ApprovalRuleRow {
    pub rule_id: String,
    pub bot_id: String,
    pub user_id: String,
    pub effect: String,
    pub tool: String,
    pub command_prefix: Option<String>,
    pub path_prefix: Option<String>,
    pub server_id: Option<String>,
    pub skill_id: Option<String>,
    pub script: Option<String>,
    pub screen: i64,
    pub app_computer_id: Option<String>,
    pub computer_id: Option<String>,
    pub seq: i64,
    pub ordinal: i64,
}
projection_row!(
    ApprovalRuleRow,
    ApprovalRules,
    ApprovalRuleUpsert,
    [
        rule_id,
        bot_id,
        user_id,
        effect,
        tool,
        command_prefix,
        path_prefix,
        server_id,
        skill_id,
        script,
        screen,
        app_computer_id,
        computer_id,
        seq,
        ordinal
    ]
);

impl ApprovalRuleRow {
    pub fn from_view(
        view: &crate::state::RuleView,
        ordinal: u32,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            rule_id: view.rule.to_string(),
            bot_id: view.bot.to_string(),
            user_id: view.user.to_string(),
            effect: scalar_str(&view.effect)?,
            tool: view.tool.clone(),
            command_prefix: view.command_prefix.clone(),
            path_prefix: view.path_prefix.clone(),
            server_id: view.server.map(|id| id.to_string()),
            skill_id: view.skill.map(|id| id.to_string()),
            script: view.script.clone(),
            screen: i64::from(view.screen),
            app_computer_id: view.app_computer.map(|id| id.to_string()),
            computer_id: view.computer.map(|id| id.to_string()),
            seq: view.seq.as_i64(),
            ordinal: i64::from(ordinal),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SkillRow {
    pub skill_id: String,
    pub library: String,
    pub bot_id: Option<String>,
    pub name: String,
    pub description: String,
    pub body: String,
    pub scripts_json: String,
    pub references_json: String,
    pub assets_json: String,
    pub by_user_id: String,
    pub plugin_id: Option<String>,
    pub seq: i64,
    pub ordinal: i64,
}
projection_row!(
    SkillRow,
    Skills,
    SkillUpsert,
    [
        skill_id,
        library,
        bot_id,
        name,
        description,
        body,
        scripts_json,
        references_json,
        assets_json,
        by_user_id,
        plugin_id,
        seq,
        ordinal
    ]
);

impl SkillRow {
    pub fn from_view(
        view: &crate::state::SkillView,
        ordinal: u32,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            skill_id: view.id.to_string(),
            library: scalar_str(&view.library)?,
            bot_id: view.bot.map(|id| id.to_string()),
            name: view.name.clone(),
            description: view.description.clone(),
            body: view.body.clone(),
            scripts_json: if view.script_safety_history.is_empty() {
                encode_sorted_json(&view.scripts)?
            } else {
                encode_sorted_json(&serde_json::json!({
                    "scripts": view.scripts,
                    "script_safety_history": view.script_safety_history,
                }))?
            },
            references_json: encode_sorted_json(&view.references)?,
            assets_json: encode_sorted_json(&view.assets)?,
            by_user_id: view.by.to_string(),
            plugin_id: view.plugin.map(|id| id.to_string()),
            seq: view.seq.as_i64(),
            ordinal: i64::from(ordinal),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct McpRow {
    pub server_id: String,
    pub name: String,
    pub url: Option<String>,
    pub command: Option<String>,
    pub args_json: String,
    pub env_json: String,
    pub cwd: Option<String>,
    pub data_cwd: i64,
    pub scope: String,
    pub user_id: Option<String>,
    pub by_user_id: String,
    pub plugin_id: Option<String>,
    pub headers_json: String,
    pub oauth_client_json: Option<String>,
    pub user_oauth_clients_json: Option<String>,
    pub auth_required: i64,
    pub seq: i64,
    pub ordinal: i64,
}
projection_row!(
    McpRow,
    Mcps,
    McpUpsert,
    [
        server_id,
        name,
        url,
        command,
        args_json,
        env_json,
        cwd,
        data_cwd,
        scope,
        user_id,
        by_user_id,
        plugin_id,
        headers_json,
        oauth_client_json,
        user_oauth_clients_json,
        auth_required,
        seq,
        ordinal
    ]
);

impl McpRow {
    pub fn from_view(
        view: &crate::state::McpServerView,
        ordinal: u32,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            server_id: view.server.to_string(),
            name: view.name.clone(),
            url: view.url.clone(),
            command: view.command.clone(),
            args_json: encode_sorted_json(&view.args)?,
            env_json: encode_sorted_json(&view.env)?,
            cwd: view.cwd.clone(),
            data_cwd: i64::from(view.data_cwd),
            scope: scalar_str(&view.scope)?,
            user_id: view.user.map(|id| id.to_string()),
            by_user_id: view.by.to_string(),
            plugin_id: view.plugin.map(|id| id.to_string()),
            headers_json: encode_sorted_json(&view.headers)?,
            oauth_client_json: view
                .oauth_client
                .as_ref()
                .map(encode_sorted_json)
                .transpose()?,
            user_oauth_clients_json: (!view.user_oauth_clients.is_empty())
                .then(|| encode_sorted_json(&view.user_oauth_clients))
                .transpose()?,
            auth_required: i64::from(view.auth_required),
            seq: view.seq.as_i64(),
            ordinal: i64::from(ordinal),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PluginRow {
    pub plugin_id: String,
    pub name: String,
    pub version: Option<String>,
    pub digest: String,
    pub commit_sha: Option<String>,
    pub source: String,
    pub source_identity: Option<String>,
    pub enabled: i64,
    pub servers_json: String,
    pub skills_json: String,
    pub skipped_json: String,
    pub seq: i64,
    pub ordinal: i64,
}
projection_row!(
    PluginRow,
    Plugins,
    PluginUpsert,
    [
        plugin_id,
        name,
        version,
        digest,
        commit_sha,
        source,
        source_identity,
        enabled,
        servers_json,
        skills_json,
        skipped_json,
        seq,
        ordinal
    ]
);

impl PluginRow {
    pub fn from_view(
        view: &crate::state::PluginView,
        ordinal: u32,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            plugin_id: view.plugin.to_string(),
            name: view.name.clone(),
            version: view.version.clone(),
            digest: view.digest.clone(),
            commit_sha: view.commit.clone(),
            source: view.source.clone(),
            source_identity: view.source_identity.clone(),
            enabled: i64::from(view.enabled),
            servers_json: if view.mcp_outgoing_drafts.is_empty() && !view.mcp_outgoing_drafts_forced
            {
                encode_sorted_json(&view.servers)?
            } else {
                encode_sorted_json(&serde_json::json!({
                    "servers": view.servers,
                    "mcp_outgoing_drafts": view.mcp_outgoing_drafts,
                    "mcp_outgoing_drafts_forced": view.mcp_outgoing_drafts_forced,
                }))?
            },
            skills_json: encode_sorted_json(&view.skills)?,
            skipped_json: encode_sorted_json(&view.skipped)?,
            seq: view.seq.as_i64(),
            ordinal: i64::from(ordinal),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VaultEntryRow {
    pub entry_id: String,
    pub owner_id: String,
    pub kind: String,
    pub name: String,
    pub label: String,
    pub hint: String,
    pub bots_json: String,
    pub template: Option<String>,
    pub schema_json: Option<String>,
    pub values_json: Option<String>,
    pub ephemeral_run_id: Option<String>,
    pub sealed_id: Option<String>,
    pub seq: i64,
    pub ordinal: i64,
    pub last_used_at: Option<i64>,
    pub last_used_by_bot_id: Option<String>,
}
projection_row!(
    VaultEntryRow,
    VaultEntries,
    VaultEntryUpsert,
    [
        entry_id,
        owner_id,
        kind,
        name,
        label,
        hint,
        bots_json,
        template,
        schema_json,
        values_json,
        ephemeral_run_id,
        sealed_id,
        seq,
        ordinal,
        last_used_at,
        last_used_by_bot_id
    ]
);

impl VaultEntryRow {
    pub fn from_view(
        view: &crate::state::VaultView,
        ordinal: u32,
        last_use: Option<(neha::time::Timestamp, Id)>,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            entry_id: view.entry.to_string(),
            owner_id: view.owner.to_string(),
            kind: scalar_str(&view.kind)?,
            name: view.name.clone(),
            label: view.label.clone(),
            hint: view.hint.clone(),
            bots_json: encode_sorted_json(&view.bots)?,
            template: view.template.as_ref().map(scalar_str).transpose()?,
            schema_json: view.schema.as_ref().map(encode_sorted_json).transpose()?,
            values_json: view.values.as_ref().map(encode_sorted_json).transpose()?,
            ephemeral_run_id: view.ephemeral_run.map(|id| id.to_string()),
            sealed_id: view.sealed.map(|id| id.to_string()),
            seq: view.seq.as_i64(),
            ordinal: i64::from(ordinal),
            last_used_at: last_use.map(|(at, _)| at.as_microseconds()),
            last_used_by_bot_id: last_use.map(|(_, bot)| bot.to_string()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UserPreferenceRow {
    pub user_id: String,
    pub in_flight_mode: Option<String>,
    pub approval_mode: Option<String>,
    pub primary_bot_id: Option<String>,
    pub primary_bot_initialized: i64,
    pub web_search_json: Option<String>,
}
projection_row!(
    UserPreferenceRow,
    UserPreferences,
    UserPreferenceUpsert,
    [
        user_id,
        in_flight_mode,
        approval_mode,
        primary_bot_id,
        primary_bot_initialized,
        web_search_json
    ]
);

impl UserPreferenceRow {
    pub fn from_parts(
        user: Id,
        in_flight_mode: Option<neha::record::InFlightMode>,
        approval_mode: Option<neha::record::ApprovalMode>,
        primary_bot: Option<Id>,
        primary_bot_initialized: bool,
        web_search: Option<&neha::surface::StoredWebSearchConfig>,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            user_id: user.to_string(),
            in_flight_mode: in_flight_mode.as_ref().map(scalar_str).transpose()?,
            approval_mode: approval_mode.as_ref().map(scalar_str).transpose()?,
            primary_bot_id: primary_bot.map(|id| id.to_string()),
            primary_bot_initialized: i64::from(primary_bot_initialized),
            web_search_json: web_search.map(encode_json).transpose()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NotificationMuteRow {
    pub user_id: String,
    pub scope_json: String,
    pub muted: i64,
}
projection_row!(
    NotificationMuteRow,
    NotificationMutes,
    NotificationMuteUpsert,
    [user_id, scope_json, muted]
);

impl NotificationMuteRow {
    pub fn from_parts(
        user: Id,
        scope: neha::record::NotificationScope,
        muted: bool,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            user_id: user.to_string(),
            scope_json: encode_sorted_json(&scope)?,
            muted: i64::from(muted),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ApprovalExceptionRow {
    pub user_id: String,
    pub id: String,
    pub effect: String,
    pub text: String,
    pub enabled: i64,
    pub created_at: i64,
}
projection_row!(
    ApprovalExceptionRow,
    ApprovalExceptions,
    ApprovalExceptionUpsert,
    [user_id, id, effect, text, enabled, created_at]
);

impl ApprovalExceptionRow {
    pub fn from_view(
        user: Id,
        view: &crate::state::ApprovalExceptionView,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            user_id: user.to_string(),
            id: view.id.clone(),
            effect: view.effect.as_str().to_owned(),
            text: view.text.clone(),
            enabled: i64::from(view.enabled),
            created_at: view.created_at,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LabsOverrideRow {
    pub scope: String,
    pub user_id: String,
    pub flag_key: String,
    pub enabled: i64,
    pub updated_seq: i64,
}
projection_row!(
    LabsOverrideRow,
    LabsOverrides,
    LabsOverrideUpsert,
    [scope, user_id, flag_key, enabled, updated_seq]
);

impl LabsOverrideRow {
    #[must_use]
    pub fn from_record(
        scope: neha::flags::LabsScope,
        user_id: Option<Id>,
        flag_key: &str,
        record: crate::state::LabsOverrideRecord,
    ) -> Self {
        Self {
            scope: match scope {
                neha::flags::LabsScope::Space => "space".to_owned(),
                neha::flags::LabsScope::User => "user".to_owned(),
            },
            user_id: user_id.map_or_else(String::new, |id| id.to_string()),
            flag_key: flag_key.to_owned(),
            enabled: i64::from(record.enabled),
            updated_seq: record.updated_seq,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FirstUseConsentRow {
    pub bot_id: String,
    pub user_id: String,
    pub computer_id: String,
}
projection_row!(
    FirstUseConsentRow,
    FirstUseConsents,
    FirstUseConsentUpsert,
    [bot_id, user_id, computer_id]
);

impl FirstUseConsentRow {
    pub fn from_triple(bot: Id, user: Id, computer: Id) -> Self {
        Self {
            bot_id: bot.to_string(),
            user_id: user.to_string(),
            computer_id: computer.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScriptRunConsentRow {
    pub bot_id: String,
    pub user_id: String,
    pub skill_id: String,
    pub script: String,
}
projection_row!(
    ScriptRunConsentRow,
    ScriptRunConsents,
    ScriptRunConsentUpsert,
    [bot_id, user_id, skill_id, script]
);

impl ScriptRunConsentRow {
    pub fn from_parts(bot: Id, user: Id, skill: Id, script: String) -> Self {
        Self {
            bot_id: bot.to_string(),
            user_id: user.to_string(),
            skill_id: skill.to_string(),
            script,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OwnerComputerConsentRow {
    pub owner_id: String,
    pub computer_id: String,
}
projection_row!(
    OwnerComputerConsentRow,
    OwnerComputerConsents,
    OwnerComputerConsentUpsert,
    [owner_id, computer_id]
);

impl OwnerComputerConsentRow {
    pub fn from_pair(owner: Id, computer: Id) -> Self {
        Self {
            owner_id: owner.to_string(),
            computer_id: computer.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScreenGenerationRow {
    pub computer_id: String,
    pub bot_key: String,
    pub generation: i64,
}
projection_row!(
    ScreenGenerationRow,
    ScreenGenerations,
    ScreenGenerationUpsert,
    [computer_id, bot_key, generation]
);

impl ScreenGenerationRow {
    pub fn from_parts(
        computer: Id,
        bot: Option<Id>,
        generation: u64,
    ) -> Result<Self, ProjectionMaterializeError> {
        let generation = i64::try_from(generation)
            .map_err(|_| ProjectionMaterializeError::Integer { value: generation })?;
        Ok(Self {
            computer_id: computer.to_string(),
            bot_key: bot.map(|id| id.to_string()).unwrap_or_default(),
            generation,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScreenMoveRow {
    pub bot_id: String,
    pub from_computer_id: String,
}
projection_row!(
    ScreenMoveRow,
    ScreenMoves,
    ScreenMoveUpsert,
    [bot_id, from_computer_id]
);

impl ScreenMoveRow {
    pub fn from_pair(bot: Id, from_computer: Id) -> Self {
        Self {
            bot_id: bot.to_string(),
            from_computer_id: from_computer.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ActiveRunRow {
    pub run_id: String,
    pub chat_id: String,
    pub bot_id: String,
    pub status: String,
    pub state_json: String,
}
projection_row!(
    ActiveRunRow,
    ActiveRuns,
    ActiveRunUpsert,
    [run_id, chat_id, bot_id, status, state_json]
);

impl ActiveRunRow {
    pub fn from_dto(
        dto: &crate::entities::dto::ActiveRunDto,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            run_id: dto.id.to_string(),
            chat_id: dto.chat.to_string(),
            bot_id: dto.bot.to_string(),
            status: scalar_str(&dto.status)?,
            state_json: encode_sorted_json(dto)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ActiveRunEntryRow {
    pub run_id: String,
    pub entry_kind: String,
    pub entry_key: String,
    pub data_json: String,
}
projection_row!(
    ActiveRunEntryRow,
    ActiveRunEntries,
    ActiveRunEntryUpsert,
    [run_id, entry_kind, entry_key, data_json]
);

impl ActiveRunEntryRow {
    pub const KIND_REPLY: &'static str = "reply";
    pub const KIND_STEER: &'static str = "steer";
    pub const KIND_ANSWER: &'static str = "answer";
    pub const KIND_REPLY_SEQ: &'static str = "reply_seq";
    pub const KIND_WAIT_SKIP: &'static str = "wait_skip";
    pub const KIND_LOCAL_RUN: &'static str = "local_run";
    pub const KIND_RUN_DENIED_CALLS: &'static str = "run_denied_calls";
    pub const KIND_SCREEN_RUN: &'static str = "screen_run";
    pub const KIND_APP_CONTROL_RUN: &'static str = "app_control_run";
    pub const KIND_RUN_APP_ACCESS: &'static str = "run_app_access";
    pub const KIND_RUN_APP_FOREGROUND: &'static str = "run_app_foreground";

    /// Authoritative `entry_key` for `KIND_ANSWER` rows (`[step, call]`).
    pub fn answer_key(step: u32, call: &str) -> String {
        serde_json::to_string(&(step, call)).expect("answer key serializes")
    }

    /// Authoritative `entry_key` for application Run-consent rows
    /// (`[computer, app_id]`).
    pub fn app_key(computer: Id, app_id: &str) -> String {
        serde_json::to_string(&(computer, app_id)).expect("app key serializes")
    }

    pub fn from_payload(
        run_id: Id,
        entry_kind: &'static str,
        entry_key: String,
        value: &impl Serialize,
    ) -> Result<Self, ProjectionMaterializeError> {
        Ok(Self {
            run_id: run_id.to_string(),
            entry_kind: entry_kind.to_owned(),
            entry_key,
            data_json: encode_sorted_json(value)?,
        })
    }
}
