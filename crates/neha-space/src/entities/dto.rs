//! Versioned internal persistence DTOs for `space_entities`.
//!
//! These are deliberately not the wire `*View` types. In particular they keep
//! the deterministic fields hidden by wire `#[serde(skip)]`, omit process-only
//! facts, and carry the ordinal of Vec-backed entities.

use std::collections::BTreeMap;

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use neha::record::{
    ActionStatus, ApprovalReason, ApprovalScope, BotAccess, Caution, ComputerSharing, GroupRole,
    InFlightMode, McpScope, NotificationScope, PlanEntry, QuestionDecision, QuestionInput,
    RuleEffect, RunReply, RunStatus, SkillFile, SkillLibrary, SkillScript,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::vault::{VaultBots, VaultKind, VaultSchema, VaultTemplate};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::state::{
    ActionView, ApprovalView, BoardView, BotView, ChatStatus, ChatView, ComputerView, GroupView,
    McpServerView, MemoryView, ModelView, PluginView, ProviderView, QuestionView, RuleView,
    RunView, SkillView, StandingWorkView, StepView, UserView, VaultRequestView, VaultView,
};
use neha::usage::Usage;

pub(crate) const ENTITY_DTO_VERSION: u16 = 1;

const fn unix_epoch() -> Timestamp {
    Timestamp::UNIX_EPOCH
}

const fn seq_zero() -> Seq {
    Seq::ZERO
}

const fn true_capability() -> bool {
    true
}

fn default_standing_trigger() -> neha::record::StandingTrigger {
    neha::record::StandingTrigger::Schedule(neha::record::StandingSchedule {
        at: None,
        every_seconds: Some(900),
        daily: None,
        weekly: None,
        monthly: None,
    })
}

fn empty_question_input() -> QuestionInput {
    QuestionInput {
        text: String::new(),
        options: None,
        detail: None,
    }
}

fn default_mcp_scope() -> McpScope {
    McpScope::User
}

fn default_notification_scope() -> NotificationScope {
    NotificationScope::Space
}

fn default_run_answer_kind() -> RunAnswerKind {
    RunAnswerKind::Vault
}

fn default_rule_effect() -> RuleEffect {
    RuleEffect::Ask
}

fn default_skill_library() -> SkillLibrary {
    SkillLibrary::Bot
}

fn default_vault_kind() -> VaultKind {
    VaultKind::Key
}

fn default_memory_kind() -> MemoryKind {
    MemoryKind::Rule
}

fn default_memory_scope() -> MemoryScope {
    MemoryScope::Owner
}

fn default_memory_source_kind() -> MemorySourceKind {
    MemorySourceKind::Command
}

fn default_run_status() -> RunStatus {
    RunStatus::Queued
}

fn deserialize_run_decision<'de, D>(deserializer: D) -> Result<Option<Option<u64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<u64>::deserialize(deserializer).map(Some)
}

fn default_action_status() -> ActionStatus {
    ActionStatus::Unknown
}

fn default_approval_reason() -> ApprovalReason {
    ApprovalReason::Rule
}

fn default_computer_sharing() -> ComputerSharing {
    ComputerSharing::Exclusive
}

fn empty_run_reply() -> RunReply {
    RunReply {
        run: Id::default(),
        step: 0,
        consumed_steers: Vec::new(),
        content: None,
        calls: Vec::new(),
        usage: None,
        decision: None,
        consumed_deliveries: Vec::new(),
    }
}

fn empty_skipped_call() -> neha::record::SkippedCall {
    neha::record::SkippedCall {
        call: String::new(),
        text: String::new(),
        index: None,
    }
}

/// Copies a wire shape into a named internal DTO while assigning independent,
/// field-appropriate serde defaults. Extra DTO fields (`+ ...`) default from
/// `Default` when converting from the view; omitted view-only fields (`; ...`)
/// default from `Default` when hydrating back to the view.
macro_rules! copy_dto {
    (@emit $name:ident, $source:ty { $($field:ident: $ty:ty $(= $default:literal)?),* $(,)? }
        [$($extra:ident: $extra_ty:ty),*]
        [$($omitted:ident),*]) => {
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        pub(crate) struct $name {
            $(
                #[serde(default $(= $default)?)]
                pub(crate) $field: $ty,
            )*
            $(
                #[serde(default)]
                pub(crate) $extra: $extra_ty,
            )*
        }

        impl From<&$source> for $name {
            fn from(source: &$source) -> Self {
                Self {
                    $($field: source.$field.clone(),)*
                    $($extra: Default::default(),)*
                }
            }
        }

        impl From<$name> for $source {
            fn from(dto: $name) -> Self {
                Self {
                    $($field: dto.$field,)*
                    $($omitted: Default::default(),)*
                }
            }
        }
    };
    ($name:ident, $source:ty { $($field:ident: $ty:ty $(= $default:literal)?),* $(,)? }) => {
        copy_dto!(@emit $name, $source { $($field: $ty $(= $default)?),* } [] []);
    };
    ($name:ident, $source:ty { $($field:ident: $ty:ty $(= $default:literal)?),* $(,)? }
        ; $($omitted:ident),* $(,)?) => {
        copy_dto!(@emit $name, $source { $($field: $ty $(= $default)?),* } [] [$($omitted),*]);
    };
    ($name:ident, $source:ty { $($field:ident: $ty:ty $(= $default:literal)?),* $(,)? }
        + $($extra:ident: $extra_ty:ty),* $(,)?) => {
        copy_dto!(@emit $name, $source { $($field: $ty $(= $default)?),* } [$($extra: $extra_ty),*] []);
    };
    ($name:ident, $source:ty { $($field:ident: $ty:ty $(= $default:literal)?),* $(,)? }
        + $($extra:ident: $extra_ty:ty),* ; $($omitted:ident),* $(,)?) => {
        copy_dto!(@emit $name, $source { $($field: $ty $(= $default)?),* } [$($extra: $extra_ty),*] [$($omitted),*]);
    };
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SpaceSettingsDto {
    #[serde(default)]
    pub(crate) singleton: (),
    #[serde(default)]
    pub(crate) default_thinking: Option<neha::surface::ThinkingLevel>,
    #[serde(default)]
    pub(crate) review_model: Option<Id>,
    #[serde(default)]
    pub(crate) welcome_bot_setting: Option<bool>,
    #[serde(default)]
    pub(crate) standing_work_paused: bool,
    #[serde(default)]
    pub(crate) allow_personal_providers_setting: Option<bool>,
    #[serde(default)]
    pub(crate) desktop_quotas: Option<(u32, u32)>,
    #[serde(default)]
    pub(crate) user_order: Vec<Id>,
    #[serde(default)]
    pub(crate) computer_order: Vec<Id>,
    #[serde(default)]
    pub(crate) group_order: Vec<Id>,
}

copy_dto!(
    UserDto,
    UserView {
        id: Id = "Default::default",
        display_name: String = "String::new",
        role: neha::role::Role = "Default::default",
        authenticator: bool = "Default::default",
    }
);

copy_dto!(BotDto, BotView {
    id: Id = "Default::default",
    owner: Id = "Default::default",
    access: BotAccess = "Default::default",
    manage_bots: bool = "Default::default",
    name: String = "String::new",
    description: Option<String> = "Default::default",
    instructions: Option<String> = "Default::default",
    working_dir: Option<String> = "Default::default",
    computer: Id = "Default::default",
    chat: Id = "Default::default",
    created: Timestamp = "unix_epoch",
    full_access: bool = "Default::default",
    grants: Vec<String> = "Default::default",
    read_grants: Vec<String> = "Default::default",
    computer_access: std::collections::HashMap<Id, crate::state::ComputerAccess> = "Default::default",
    granted_computers: Vec<Id> = "Default::default",
    thinking: Option<neha::surface::ThinkingLevel> = "Default::default",
    model: Option<Id> = "Default::default",
    model_name: Option<String> = "Default::default",
    skills: Vec<Id> = "Default::default",
    mcps: Vec<Id> = "Default::default",
    picture: Option<neha::surface::BotPicture> = "Default::default",
    response_mode: neha::surface::BotResponseMode = "Default::default",
} ; usage);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ComputerDto {
    #[serde(default)]
    pub(crate) id: Id,
    #[serde(default)]
    pub(crate) owner: Id,
    #[serde(default)]
    pub(crate) kind: String,
    /// Only a Local Computer has a portable workspace path.
    #[serde(default)]
    pub(crate) workspace: Option<String>,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default = "default_computer_sharing")]
    pub(crate) sharing: ComputerSharing,
    #[serde(default)]
    pub(crate) space: bool,
    /// An SSH Computer's recorded connection settings; absent for other kinds.
    #[serde(default)]
    pub(crate) ssh: Option<neha::record::SshComputerConfig>,
    /// A Local Computer's owner-chosen execution policy; absent until chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) execution_policy: Option<neha::record::LocalExecutionPolicy>,
    /// A Local Computer's default working folder; absent uses each Bot's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) default_working_dir: Option<String>,
    /// A Hosted Computer's desktop resolution; absent reads as standard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) screen_geometry: Option<neha::record::ScreenGeometry>,
}

impl From<&ComputerView> for ComputerDto {
    fn from(source: &ComputerView) -> Self {
        Self {
            id: source.id,
            owner: source.owner,
            kind: source.kind.clone(),
            // A Local and an SSH Computer keep a portable directory: the
            // machine's Workspace and the default remote directory. A Hosted
            // Computer's root is derived by the Space at runtime instead.
            workspace: matches!(source.kind.as_str(), "local" | "ssh")
                .then(|| source.workspace.clone()),
            name: source.name.clone(),
            sharing: source.sharing,
            space: source.space,
            ssh: source.ssh.clone(),
            execution_policy: source.execution_policy,
            default_working_dir: source.default_working_dir.clone(),
            screen_geometry: source.screen_geometry,
        }
    }
}

copy_dto!(ChatDto, ChatView {
    id: Id = "Default::default",
    owner: Id = "Default::default",
    bot: Id = "Default::default",
    status: ChatStatus = "Default::default",
    active_run: Option<Id> = "Default::default",
    plan: Option<crate::state::PlanProgress> = "Default::default",
    waiting: Option<crate::state::RunWaitView> = "Default::default",
} + failed: bool ; background);

copy_dto!(GroupDto, GroupView {
    id: Id = "Default::default",
    owner: Id = "Default::default",
    name: String = "String::new",
    description: Option<String> = "Default::default",
    created: Timestamp = "unix_epoch",
    members: Vec<crate::state::GroupMemberView> = "Default::default",
    everyone: Option<GroupRole> = "Default::default",
    status: ChatStatus = "Default::default",
    active_runs: Vec<crate::state::GroupRunSummary> = "Default::default",
    deleted_bots: Vec<crate::state::BotTombstone> = "Default::default",
    board_id: Option<Id> = "Default::default",
    canvas: Option<crate::state::CanvasView> = "Default::default",
} + failed: bool ; background, canvas_present);

copy_dto!(ProviderDto, ProviderView {
    id: Id = "Default::default",
    protocol: String = "String::new",
    base_url: String = "String::new",
    vendor: Option<String> = "Default::default",
    metadata_vendor: Option<String> = "Default::default",
    discovery_mode: Option<neha::surface::ProviderDiscoveryMode> = "Default::default",
    owner: Option<Id> = "Default::default",
    scope: neha::usage::ProviderScope = "Default::default",
    name: Option<String> = "Default::default",
    enabled: Option<bool> = "Default::default",
});

copy_dto!(ModelDto, ModelView {
    id: Id = "Default::default",
    provider: Id = "Default::default",
    name: String = "String::new",
    context_limit: u32 = "Default::default",
    max_output: u32 = "Default::default",
    reads_images: bool = "Default::default",
    thinks: bool = "Default::default",
    tools: bool = "true_capability",
    thinking: Option<neha::surface::Thinking> = "Default::default",
    thinking_levels: Vec<neha::surface::ThinkingLevel> = "Default::default",
    source: Option<neha::surface::ModelSource> = "Default::default",
    overrides: Option<neha::surface::ModelOverrides> = "Default::default",
    display_name: Option<String> = "Default::default",
    status: Option<String> = "Default::default",
    release_date: Option<String> = "Default::default",
    metadata_unavailable: Option<bool> = "Default::default",
    field_sources: Option<neha::surface::ModelFieldSources> = "Default::default",
    pricing: Option<neha::usage::ModelPricing> = "Default::default",
    scope: neha::usage::ProviderScope = "Default::default",
    is_default: bool = "Default::default",
});

copy_dto!(RuleDto, RuleView {
    rule: Id = "Default::default",
    bot: Id = "Default::default",
    user: Id = "Default::default",
    effect: RuleEffect = "default_rule_effect",
    tool: String = "String::new",
    command_prefix: Option<String> = "Default::default",
    path_prefix: Option<String> = "Default::default",
    server: Option<Id> = "Default::default",
    skill: Option<Id> = "Default::default",
    script: Option<String> = "Default::default",
    screen: bool = "Default::default",
    app_computer: Option<Id> = "Default::default",
    computer: Option<Id> = "Default::default",
    seq: Seq = "seq_zero",
} + ordinal: u32);

copy_dto!(SkillDto, SkillView {
    id: Id = "Default::default",
    library: SkillLibrary = "default_skill_library",
    bot: Option<Id> = "Default::default",
    name: String = "String::new",
    description: String = "String::new",
    body: String = "String::new",
    scripts: Vec<SkillScript> = "Default::default",
    references: Vec<SkillFile> = "Default::default",
    assets: Vec<SkillFile> = "Default::default",
    by: Id = "Default::default",
    plugin: Option<Id> = "Default::default",
    seq: Seq = "seq_zero",
} + ordinal: u32);

copy_dto!(McpServerDto, McpServerView {
    server: Id = "Default::default",
    name: String = "String::new",
    url: Option<String> = "Default::default",
    command: Option<String> = "Default::default",
    args: Vec<String> = "Default::default",
    env: BTreeMap<String, String> = "Default::default",
    cwd: Option<String> = "Default::default",
    data_cwd: bool = "Default::default",
    scope: McpScope = "default_mcp_scope",
    user: Option<Id> = "Default::default",
    by: Id = "Default::default",
    plugin: Option<Id> = "Default::default",
    headers: BTreeMap<String, String> = "Default::default",
    oauth_client: Option<crate::state::McpOAuthClientView> = "Default::default",
    auth_required: bool = "Default::default",
    seq: Seq = "seq_zero",
} + ordinal: u32);

copy_dto!(PluginDto, PluginView {
    plugin: Id = "Default::default",
    name: String = "String::new",
    version: Option<String> = "Default::default",
    digest: String = "String::new",
    commit: Option<String> = "Default::default",
    source: String = "String::new",
    source_identity: Option<String> = "Default::default",
    enabled: bool = "Default::default",
    servers: Vec<Id> = "Default::default",
    skills: Vec<Id> = "Default::default",
    skipped: Vec<String> = "Default::default",
    seq: Seq = "seq_zero",
} + ordinal: u32);

/// One Vault entry as `space_entities` holds it.
///
/// Its `bots` is optional so a payload that predates the field (or lost it)
/// fails closed instead of widening the entry to every Bot: an absent list is
/// refused, while an empty list is the User's deliberate "no Bot yet".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct VaultEntryDto {
    #[serde(default)]
    pub(crate) entry: Id,
    #[serde(default)]
    pub(crate) owner: Id,
    #[serde(default = "default_vault_kind")]
    pub(crate) kind: VaultKind,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) hint: String,
    #[serde(default)]
    pub(crate) bots: Option<VaultBots>,
    #[serde(default)]
    pub(crate) template: Option<VaultTemplate>,
    #[serde(default)]
    pub(crate) schema: Option<Box<VaultSchema>>,
    #[serde(default)]
    pub(crate) values: Option<std::collections::BTreeMap<String, Value>>,
    #[serde(default)]
    pub(crate) ephemeral_run: Option<Id>,
    #[serde(default)]
    pub(crate) sealed: Option<Id>,
    #[serde(default = "seq_zero")]
    pub(crate) seq: Seq,
    #[serde(default)]
    pub(crate) ordinal: u32,
}

impl From<&VaultView> for VaultEntryDto {
    fn from(source: &VaultView) -> Self {
        Self {
            entry: source.entry,
            owner: source.owner,
            kind: source.kind,
            name: source.name.clone(),
            label: source.label.clone(),
            hint: source.hint.clone(),
            bots: Some(source.bots.clone()),
            template: source.template,
            schema: source.schema.clone(),
            values: source.values.clone(),
            ephemeral_run: source.ephemeral_run,
            sealed: source.sealed,
            seq: source.seq,
            ordinal: 0,
        }
    }
}

impl From<VaultEntryDto> for VaultView {
    fn from(dto: VaultEntryDto) -> Self {
        Self {
            entry: dto.entry,
            owner: dto.owner,
            kind: dto.kind,
            name: dto.name,
            label: dto.label,
            hint: dto.hint,
            // A row without this field never reaches the view: validation
            // refuses it before hydration.
            bots: dto.bots.unwrap_or(VaultBots::Chosen(Vec::new())),
            template: dto.template,
            schema: dto.schema,
            values: dto.values,
            ephemeral_run: dto.ephemeral_run,
            sealed: dto.sealed,
            seq: dto.seq,
        }
    }
}

copy_dto!(MemoryDto, MemoryView {
    memory: Id = "Default::default",
    bot: Id = "Default::default",
    kind: MemoryKind = "default_memory_kind",
    scope: MemoryScope = "default_memory_scope",
    scope_id: Option<Id> = "Default::default",
    author: Id = "Default::default",
    author_bot: bool = "Default::default",
    acting: Id = "Default::default",
    source: Id = "Default::default",
    source_kind: MemorySourceKind = "default_memory_source_kind",
    text: String = "String::new",
    at: Timestamp = "unix_epoch",
    seq: Seq = "seq_zero",
    superseded: bool = "Default::default",
    superseded_by: Option<Id> = "Default::default",
} + ordinal: u32);

copy_dto!(BoardDto, BoardView {
    board: Id = "Default::default",
    owner: Id = "Default::default",
    name: String = "String::new",
    description: Option<String> = "Default::default",
    claimants: Vec<Id> = "Default::default",
    tags: Vec<String> = "Default::default",
    created: Timestamp = "unix_epoch",
    standalone: bool = "Default::default",
    members: Vec<crate::state::GroupMemberView> = "Default::default",
    everyone: Option<GroupRole> = "Default::default",
    archived: bool = "Default::default",
    canvas: Option<crate::state::CanvasView> = "Default::default",
    deleted_bots: Vec<crate::state::BotTombstone> = "Default::default",
} + failed: bool ; canvas_present);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct AccessDto {
    #[serde(default)]
    pub(crate) full_access: bool,
    #[serde(default)]
    pub(crate) grants: Vec<String>,
    #[serde(default)]
    pub(crate) read_grants: Vec<String>,
    #[serde(default)]
    pub(crate) cwd_writable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) computers: Vec<neha::record::RunComputerAccess>,
}

impl From<&crate::state::AccessView> for AccessDto {
    fn from(source: &crate::state::AccessView) -> Self {
        Self {
            full_access: source.full_access,
            grants: source.grants.clone(),
            read_grants: source.read_grants.clone(),
            cwd_writable: source.cwd_writable,
            computers: source.computers.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ActiveRunDto {
    #[serde(default)]
    pub(crate) id: Id,
    #[serde(default)]
    pub(crate) chat: Id,
    #[serde(default)]
    pub(crate) bot: Id,
    #[serde(default)]
    pub(crate) acting: Id,
    #[serde(default)]
    pub(crate) command: Id,
    #[serde(default)]
    pub(crate) settles_command: bool,
    #[serde(default)]
    pub(crate) allow_silent: bool,
    #[serde(default)]
    pub(crate) origin: neha::record::RunOrigin,
    #[serde(default)]
    pub(crate) standing_work: Option<Id>,
    #[serde(default)]
    pub(crate) quiet: bool,
    #[serde(default)]
    pub(crate) standing_command: Option<String>,
    #[serde(default)]
    pub(crate) standing_interval: Option<u64>,
    #[serde(default)]
    pub(crate) standing_generation: Option<u64>,
    #[serde(default)]
    pub(crate) standing_scheduled_at: Option<Timestamp>,
    #[serde(default)]
    pub(crate) standing_manual: bool,
    #[serde(default)]
    pub(crate) standing_instruction: Option<String>,
    #[serde(default)]
    pub(crate) session_time_zone: Option<String>,
    #[serde(default)]
    pub(crate) budget_deadline: Option<Timestamp>,
    #[serde(default)]
    pub(crate) message: Id,
    #[serde(default)]
    pub(crate) thread_id: Option<Id>,
    #[serde(default)]
    pub(crate) subagent: Option<Id>,
    #[serde(default)]
    pub(crate) subagent_title: Option<String>,
    #[serde(default)]
    pub(crate) subagent_parent: Option<Id>,
    #[serde(default)]
    pub(crate) input: Option<String>,
    #[serde(default)]
    pub(crate) result: Option<String>,
    #[serde(default)]
    pub(crate) delivered: bool,
    #[serde(default = "seq_zero")]
    pub(crate) seq: Seq,
    #[serde(default)]
    pub(crate) started: Option<Seq>,
    #[serde(default)]
    pub(crate) started_at: Option<Timestamp>,
    #[serde(default = "default_run_status")]
    pub(crate) status: RunStatus,
    #[serde(default)]
    pub(crate) reply: Option<Id>,
    #[serde(default)]
    pub(crate) usage: Option<Usage>,
    #[serde(default = "seq_zero")]
    pub(crate) usage_seq: Seq,
    #[serde(default)]
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) approval: Option<Id>,
    #[serde(default)]
    pub(crate) vault_request: Option<Id>,
    #[serde(default)]
    pub(crate) question: Option<Id>,
    #[serde(default)]
    pub(crate) cwd: Option<String>,
    #[serde(default)]
    pub(crate) cwd_writable: bool,
    #[serde(default)]
    pub(crate) cwd_configured: bool,
    #[serde(default)]
    pub(crate) once_grant: Option<String>,
    #[serde(default)]
    pub(crate) once_read_grant: Option<String>,
    #[serde(default)]
    pub(crate) computer: Option<Id>,
    #[serde(default)]
    pub(crate) access: Option<AccessDto>,
    #[serde(default)]
    pub(crate) plan: Vec<PlanEntry>,
    /// Whether the finished Run read external untrusted text. A record written
    /// before the field existed keeps `None`, which a reader treats as tainted.
    #[serde(default)]
    pub(crate) tainted: Option<bool>,
    #[serde(default)]
    pub(crate) waiting: Option<crate::state::RunWaitView>,
    #[serde(default)]
    pub(crate) run_observation: Option<u64>,
    #[serde(default)]
    #[serde(deserialize_with = "deserialize_run_decision")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) run_decision: Option<Option<u64>>,
    #[serde(default)]
    pub(crate) observation_required: bool,
    #[serde(default)]
    pub(crate) resume_note: Option<String>,
    #[serde(default)]
    pub(crate) handoff: bool,
    #[serde(default)]
    pub(crate) handoff_since: Option<Seq>,
    #[serde(default)]
    pub(crate) handoff_observed: bool,
    #[serde(default)]
    pub(crate) attended: bool,
    #[serde(default)]
    pub(crate) handed_off: bool,
    #[serde(default)]
    pub(crate) addressed_by_steer: bool,
    #[serde(default)]
    pub(crate) usage_total: Option<Usage>,
    #[serde(default)]
    pub(crate) usage_replies: Vec<u32>,
    #[serde(default)]
    pub(crate) usage_steps: Vec<u32>,
    #[serde(default)]
    pub(crate) message_app_context_seq: Option<Seq>,
    #[serde(default)]
    pub(crate) message_app_context: Vec<neha::record::AppContextEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_activity: Option<Timestamp>,
}

impl From<&RunView> for ActiveRunDto {
    fn from(source: &RunView) -> Self {
        Self {
            id: source.id,
            chat: source.chat,
            bot: source.bot,
            acting: source.acting,
            command: source.command,
            settles_command: source.settles_command,
            allow_silent: source.allow_silent,
            origin: source.origin,
            standing_work: source.standing_work,
            quiet: source.quiet,
            standing_command: source.standing_command.clone(),
            standing_interval: source.standing_interval,
            standing_generation: source.standing_generation,
            standing_scheduled_at: source.standing_scheduled_at,
            standing_manual: source.standing_manual,
            standing_instruction: source.standing_instruction.clone(),
            session_time_zone: source.session_time_zone.clone(),
            budget_deadline: source.budget_deadline,
            message: source.message,
            thread_id: source.thread_id,
            subagent: source.subagent,
            subagent_title: source.subagent_title.clone(),
            subagent_parent: source.subagent_parent,
            input: source.input.clone(),
            result: source.result.clone(),
            delivered: source.delivered,
            seq: source.seq,
            started: source.started,
            started_at: source.started_at,
            status: source.status,
            reply: source.reply,
            usage: source.usage,
            usage_seq: source.usage_seq,
            error: source.error.clone(),
            approval: source.approval,
            vault_request: source.vault_request,
            question: source.question,
            cwd: source.cwd.clone(),
            cwd_writable: source.cwd_writable,
            cwd_configured: source.cwd_configured,
            once_grant: source.once_grant.clone(),
            once_read_grant: source.once_read_grant.clone(),
            computer: source.computer,
            access: source.access.as_ref().map(AccessDto::from),
            plan: source.plan.clone(),
            tainted: source.tainted,
            waiting: source.waiting.clone(),
            run_observation: None,
            run_decision: None,
            observation_required: false,
            resume_note: None,
            handoff: false,
            handoff_since: None,
            handoff_observed: false,
            attended: false,
            handed_off: false,
            addressed_by_steer: false,
            usage_total: None,
            usage_replies: Vec::new(),
            usage_steps: Vec::new(),
            message_app_context_seq: None,
            message_app_context: Vec::new(),
            last_activity: None,
        }
    }
}

copy_dto!(StepDto, StepView {
    index: u32 = "Default::default",
    usage: Option<Usage> = "Default::default",
    tool_calls: u32 = "Default::default",
    skipped: Vec<neha::record::SkippedCall> = "Default::default",
} + run: Id);

copy_dto!(ActionDto, ActionView {
    id: Id = "Default::default",
    step: u32 = "Default::default",
    tool: String = "String::new",
    arguments: Value = "Default::default",
    server: Option<Id> = "Default::default",
    computer: Option<Id> = "Default::default",
    skill: Option<Id> = "Default::default",
    script: Option<String> = "Default::default",
    script_sha256: Option<String> = "Default::default",
    finished: bool = "Default::default",
    status: ActionStatus = "default_action_status",
    output: String = "String::new",
    shell: Option<Box<neha::computer::ShellOutput>> = "Default::default",
    truncated: bool = "Default::default",
    omitted_bytes: u64 = "Default::default",
    error: Option<String> = "Default::default",
    image: Option<String> = "Default::default",
} + run: Id, screenshot_generation: Option<u64>, ordinal: u32);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RunReplyDto {
    #[serde(default)]
    pub(crate) run: Id,
    #[serde(default)]
    pub(crate) ordinal: u32,
    #[serde(default = "empty_run_reply")]
    pub(crate) reply: RunReply,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RunSteerDto {
    #[serde(default)]
    pub(crate) run: Id,
    #[serde(default)]
    pub(crate) ordinal: u32,
    #[serde(default)]
    pub(crate) message: Id,
    #[serde(default)]
    pub(crate) message_seq: Option<Seq>,
    #[serde(default)]
    pub(crate) app_context: Vec<neha::record::AppContextEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RunAnswerKind {
    Vault,
    Memory,
    Plan,
    Subagent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RunAnswerDto {
    #[serde(default)]
    pub(crate) run: Id,
    #[serde(default)]
    pub(crate) step: u32,
    #[serde(default)]
    pub(crate) call: String,
    #[serde(default = "default_run_answer_kind")]
    pub(crate) kind: RunAnswerKind,
    #[serde(default)]
    pub(crate) value: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ReplySeqDto {
    #[serde(default)]
    pub(crate) run: Id,
    #[serde(default)]
    pub(crate) step: u32,
    #[serde(default = "seq_zero")]
    pub(crate) seq: Seq,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct WaitSkipDto {
    #[serde(default)]
    pub(crate) run: Id,
    #[serde(default)]
    pub(crate) ordinal: u32,
    #[serde(default = "empty_skipped_call")]
    pub(crate) skipped: neha::record::SkippedCall,
}

copy_dto!(ApprovalCardDto, ApprovalView {
    approval: Id = "Default::default",
    run: Id = "Default::default",
    bot: Id = "Default::default",
    computer: Id = "Default::default",
    transfer_from: Option<Id> = "Default::default",
    chat: Id = "Default::default",
    thread: Option<Id> = "Default::default",
    subagent_title: Option<String> = "Default::default",
    acting: Id = "Default::default",
    action: Id = "Default::default",
    index: u32 = "Default::default",
    step: u32 = "Default::default",
    call: String = "String::new",
    tool: String = "String::new",
    arguments: Value = "Default::default",
    summary: String = "String::new",
    reason: ApprovalReason = "default_approval_reason",
    ambiguous: bool = "Default::default",
    rule: Option<Id> = "Default::default",
    lasting_scope: Option<ApprovalScope> = "Default::default",
    lasting_scope_display: Option<ApprovalScope> = "Default::default",
    server: Option<Id> = "Default::default",
    skill: Option<Id> = "Default::default",
    script: Option<String> = "Default::default",
    script_sha256: Option<String> = "Default::default",
    grant_folder: Option<String> = "Default::default",
    read_grant_folder: Option<String> = "Default::default",
    cwd: Option<String> = "Default::default",
    path_style: Option<neha::folder::PathStyle> = "Default::default",
    ssh_settings: Option<String> = "Default::default",
    transfer_from_settings: Option<String> = "Default::default",
    ssh_host_key_fingerprint: Option<String> = "Default::default",
    cautions: Vec<Caution> = "Default::default",
    decided: Option<bool> = "Default::default",
    expires_at: Option<Timestamp> = "Default::default",
    review_reason: Option<String> = "Default::default",
    expired: bool = "Default::default",
    handoff: bool = "Default::default",
    seq: Seq = "seq_zero",
});

copy_dto!(QuestionDto, QuestionView {
    question: Id = "Default::default",
    message: Id = "Default::default",
    run: Id = "Default::default",
    chat: Id = "Default::default",
    bot: Id = "Default::default",
    acting: Id = "Default::default",
    step: u32 = "Default::default",
    index: u32 = "Default::default",
    call: String = "String::new",
    input: QuestionInput = "empty_question_input",
    decision: Option<QuestionDecision> = "Default::default",
    answer: Option<Id> = "Default::default",
    expired: bool = "Default::default",
    closed: bool = "Default::default",
    expires_at: Option<Timestamp> = "Default::default",
    seq: Seq = "seq_zero",
} + answer_app_context_seq: Option<Seq>, answer_app_context: Vec<neha::record::AppContextEntry>);

copy_dto!(VaultRequestDto, VaultRequestView {
    request: Id = "Default::default",
    run: Id = "Default::default",
    chat: Id = "Default::default",
    bot: Id = "Default::default",
    acting: Id = "Default::default",
    step: u32 = "Default::default",
    index: u32 = "Default::default",
    call: String = "String::new",
    kind: VaultKind = "default_vault_kind",
    name: String = "String::new",
    label: String = "String::new",
    purpose: String = "String::new",
    replace: Option<Id> = "Default::default",
    template: Option<VaultTemplate> = "Default::default",
    schema: Option<Box<VaultSchema>> = "Default::default",
    defaults: Option<std::collections::BTreeMap<String, Value>> = "Default::default",
    ephemeral_only: bool = "Default::default",
    granted_entry: Option<Id> = "Default::default",
    granted_persistent: bool = "Default::default",
    saved: bool = "Default::default",
    declined: bool = "Default::default",
    expired: bool = "Default::default",
    answered: bool = "Default::default",
    expires_at: Option<Timestamp> = "Default::default",
    seq: Seq = "seq_zero",
});

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct NotificationMuteDto {
    #[serde(default)]
    pub(crate) user: Id,
    #[serde(default = "default_notification_scope")]
    pub(crate) scope: NotificationScope,
    #[serde(default)]
    pub(crate) muted: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct InFlightModeDto {
    #[serde(default)]
    pub(crate) user: Id,
    #[serde(default)]
    pub(crate) mode: InFlightMode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct UserApprovalModeDto {
    #[serde(default)]
    pub(crate) user: Id,
    #[serde(default)]
    pub(crate) mode: neha::record::ApprovalMode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PrimaryBotDto {
    #[serde(default)]
    pub(crate) user: Id,
    #[serde(default)]
    pub(crate) bot: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct UserIdDto {
    #[serde(default)]
    pub(crate) user: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RunIdDto {
    #[serde(default)]
    pub(crate) run: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct VaultUseDto {
    #[serde(default)]
    pub(crate) entry: Id,
    #[serde(default)]
    pub(crate) computer: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct VaultLastUseDto {
    #[serde(default)]
    pub(crate) entry: Id,
    #[serde(default = "unix_epoch")]
    pub(crate) at: Timestamp,
    #[serde(default)]
    pub(crate) bot: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct FirstUseDto {
    #[serde(default)]
    pub(crate) bot: Id,
    #[serde(default)]
    pub(crate) user: Id,
    #[serde(default)]
    pub(crate) computer: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ScriptRunDto {
    #[serde(default)]
    pub(crate) bot: Id,
    #[serde(default)]
    pub(crate) user: Id,
    #[serde(default)]
    pub(crate) skill: Id,
    #[serde(default)]
    pub(crate) script: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct McpCallDto {
    #[serde(default)]
    pub(crate) bot: Id,
    #[serde(default)]
    pub(crate) user: Id,
    #[serde(default)]
    pub(crate) server: Id,
    #[serde(default)]
    pub(crate) tool: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct OwnerComputerDto {
    #[serde(default)]
    pub(crate) owner: Id,
    #[serde(default)]
    pub(crate) computer: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RunComputerDto {
    #[serde(default)]
    pub(crate) run: Id,
    #[serde(default)]
    pub(crate) computer: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ComputerGrantDto {
    #[serde(default)]
    pub(crate) computer: Id,
    #[serde(default)]
    pub(crate) bot: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RunDeniedCallsDto {
    #[serde(default)]
    pub(crate) run: Id,
    #[serde(default)]
    pub(crate) calls: Vec<crate::state::DeniedCallKey>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ScreenGenerationDto {
    #[serde(default)]
    pub(crate) computer: Id,
    #[serde(default)]
    pub(crate) bot: Option<Id>,
    #[serde(default)]
    pub(crate) generation: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ScreenMoveDto {
    #[serde(default)]
    pub(crate) bot: Id,
    #[serde(default)]
    pub(crate) from_computer: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StandingAdmissionDto {
    #[serde(default)]
    pub(crate) run: Id,
    #[serde(default = "unix_epoch")]
    pub(crate) admitted_at: Timestamp,
    #[serde(default)]
    pub(crate) ordinal: u32,
}

copy_dto!(StandingWorkDto, StandingWorkView {
    work: Id = "Default::default",
    bot: Id = "Default::default",
    conversation: Id = "Default::default",
    creator: Id = "Default::default",
    name: String = "String::new",
    trigger: neha::record::StandingTrigger = "default_standing_trigger",
    prompt: String = "String::new",
    prompt_author: Option<Id> = "Default::default",
    time_zone: String = "String::new",
    paused: bool = "Default::default",
    done: bool = "Default::default",
    next_due: Option<Timestamp> = "Default::default",
    failures: u32 = "Default::default",
    seq: Seq = "seq_zero",
    trigger_generation: u64 = "Default::default",
    last_failed_run: Option<Id> = "Default::default",
    fingerprint: Option<String> = "Default::default",
    can_manage: Option<bool> = "Default::default",
});

/// The stable database name of an entity kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum EntityKindName {
    SpaceSettings,
    User,
    Bot,
    Computer,
    Chat,
    Group,
    Provider,
    Model,
    Rule,
    Skill,
    McpServer,
    Plugin,
    VaultEntry,
    Memory,
    Board,
    ActiveRun,
    RunReply,
    RunSteer,
    RunAnswer,
    ReplySeq,
    WaitSkip,
    Question,
    VaultRequest,
    NotificationMute,
    InFlightMode,
    UserApprovalMode,
    PrimaryBot,
    PrimaryBotInitialized,
    VaultUse,
    VaultLastUse,
    FirstUse,
    ScriptRun,
    McpCall,
    OwnerComputer,
    ComputerGrant,
    LocalRun,
    RunDeniedCalls,
    ScreenRun,
    AppControlRun,
    ScreenGeneration,
    ScreenMove,
    StandingAdmission,
    StandingWork,
}

impl EntityKindName {
    #[allow(dead_code)]
    pub(crate) const ALL: [Self; 43] = [
        Self::SpaceSettings,
        Self::User,
        Self::Bot,
        Self::Computer,
        Self::Chat,
        Self::Group,
        Self::Provider,
        Self::Model,
        Self::Rule,
        Self::Skill,
        Self::McpServer,
        Self::Plugin,
        Self::VaultEntry,
        Self::Memory,
        Self::Board,
        Self::ActiveRun,
        Self::RunReply,
        Self::RunSteer,
        Self::RunAnswer,
        Self::ReplySeq,
        Self::WaitSkip,
        Self::Question,
        Self::VaultRequest,
        Self::NotificationMute,
        Self::InFlightMode,
        Self::UserApprovalMode,
        Self::PrimaryBot,
        Self::PrimaryBotInitialized,
        Self::VaultUse,
        Self::VaultLastUse,
        Self::FirstUse,
        Self::ScriptRun,
        Self::McpCall,
        Self::OwnerComputer,
        Self::ComputerGrant,
        Self::LocalRun,
        Self::RunDeniedCalls,
        Self::ScreenRun,
        Self::AppControlRun,
        Self::ScreenGeneration,
        Self::ScreenMove,
        Self::StandingAdmission,
        Self::StandingWork,
    ];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::SpaceSettings => "space_settings",
            Self::User => "user",
            Self::Bot => "bot",
            Self::Computer => "computer",
            Self::Chat => "chat",
            Self::Group => "group",
            Self::Provider => "provider",
            Self::Model => "model",
            Self::Rule => "rule",
            Self::Skill => "skill",
            Self::McpServer => "mcp_server",
            Self::Plugin => "plugin",
            Self::VaultEntry => "vault_entry",
            Self::Memory => "memory",
            Self::Board => "board",
            Self::ActiveRun => "active_run",
            Self::RunReply => "run_reply",
            Self::RunSteer => "run_steer",
            Self::RunAnswer => "run_answer",
            Self::ReplySeq => "reply_seq",
            Self::WaitSkip => "wait_skip",
            Self::Question => "question",
            Self::VaultRequest => "vault_request",
            Self::NotificationMute => "notification_mute",
            Self::InFlightMode => "in_flight_mode",
            Self::UserApprovalMode => "user_approval_mode",
            Self::PrimaryBot => "primary_bot",
            Self::PrimaryBotInitialized => "primary_bot_initialized",
            Self::VaultUse => "vault_use",
            Self::VaultLastUse => "vault_last_use",
            Self::FirstUse => "first_use",
            Self::ScriptRun => "script_run",
            Self::McpCall => "mcp_call",
            Self::OwnerComputer => "owner_computer",
            Self::ComputerGrant => "computer_grant",
            Self::LocalRun => "local_run",
            Self::RunDeniedCalls => "run_denied_calls",
            Self::ScreenRun => "screen_run",
            Self::AppControlRun => "app_control_run",
            Self::ScreenGeneration => "screen_generation",
            Self::ScreenMove => "screen_move",
            Self::StandingAdmission => "standing_admission",
            Self::StandingWork => "standing_work",
        }
    }

    #[allow(dead_code)]
    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

/// A typed entity payload. Serialization always goes through this enum, never
/// through a wire View.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "entity", rename_all = "snake_case")]
pub(crate) enum EntityPayload {
    SpaceSettings(SpaceSettingsDto),
    User(UserDto),
    Bot(BotDto),
    Computer(ComputerDto),
    Chat(ChatDto),
    Group(GroupDto),
    Provider(ProviderDto),
    Model(Box<ModelDto>),
    Rule(RuleDto),
    Skill(SkillDto),
    McpServer(McpServerDto),
    Plugin(PluginDto),
    VaultEntry(VaultEntryDto),
    Memory(MemoryDto),
    Board(BoardDto),
    ActiveRun(Box<ActiveRunDto>),
    RunReply(RunReplyDto),
    RunSteer(RunSteerDto),
    RunAnswer(RunAnswerDto),
    ReplySeq(ReplySeqDto),
    WaitSkip(WaitSkipDto),
    Question(QuestionDto),
    VaultRequest(VaultRequestDto),
    NotificationMute(NotificationMuteDto),
    InFlightMode(InFlightModeDto),
    UserApprovalMode(UserApprovalModeDto),
    PrimaryBot(PrimaryBotDto),
    PrimaryBotInitialized(UserIdDto),
    VaultUse(VaultUseDto),
    VaultLastUse(VaultLastUseDto),
    FirstUse(FirstUseDto),
    ScriptRun(ScriptRunDto),
    McpCall(McpCallDto),
    OwnerComputer(OwnerComputerDto),
    ComputerGrant(ComputerGrantDto),
    LocalRun(RunIdDto),
    RunDeniedCalls(RunDeniedCallsDto),
    ScreenRun(RunIdDto),
    AppControlRun(RunComputerDto),
    ScreenGeneration(ScreenGenerationDto),
    ScreenMove(ScreenMoveDto),
    StandingAdmission(StandingAdmissionDto),
    StandingWork(StandingWorkDto),
}

impl EntityPayload {
    pub(crate) fn kind(&self) -> EntityKindName {
        match self {
            Self::SpaceSettings(_) => EntityKindName::SpaceSettings,
            Self::User(_) => EntityKindName::User,
            Self::Bot(_) => EntityKindName::Bot,
            Self::Computer(_) => EntityKindName::Computer,
            Self::Chat(_) => EntityKindName::Chat,
            Self::Group(_) => EntityKindName::Group,
            Self::Provider(_) => EntityKindName::Provider,
            Self::Model(_) => EntityKindName::Model,
            Self::Rule(_) => EntityKindName::Rule,
            Self::Skill(_) => EntityKindName::Skill,
            Self::McpServer(_) => EntityKindName::McpServer,
            Self::Plugin(_) => EntityKindName::Plugin,
            Self::VaultEntry(_) => EntityKindName::VaultEntry,
            Self::Memory(_) => EntityKindName::Memory,
            Self::Board(_) => EntityKindName::Board,
            Self::ActiveRun(_) => EntityKindName::ActiveRun,
            Self::RunReply(_) => EntityKindName::RunReply,
            Self::RunSteer(_) => EntityKindName::RunSteer,
            Self::RunAnswer(_) => EntityKindName::RunAnswer,
            Self::ReplySeq(_) => EntityKindName::ReplySeq,
            Self::WaitSkip(_) => EntityKindName::WaitSkip,
            Self::Question(_) => EntityKindName::Question,
            Self::VaultRequest(_) => EntityKindName::VaultRequest,
            Self::NotificationMute(_) => EntityKindName::NotificationMute,
            Self::InFlightMode(_) => EntityKindName::InFlightMode,
            Self::UserApprovalMode(_) => EntityKindName::UserApprovalMode,
            Self::PrimaryBot(_) => EntityKindName::PrimaryBot,
            Self::PrimaryBotInitialized(_) => EntityKindName::PrimaryBotInitialized,
            Self::VaultUse(_) => EntityKindName::VaultUse,
            Self::VaultLastUse(_) => EntityKindName::VaultLastUse,
            Self::FirstUse(_) => EntityKindName::FirstUse,
            Self::ScriptRun(_) => EntityKindName::ScriptRun,
            Self::McpCall(_) => EntityKindName::McpCall,
            Self::OwnerComputer(_) => EntityKindName::OwnerComputer,
            Self::ComputerGrant(_) => EntityKindName::ComputerGrant,
            Self::LocalRun(_) => EntityKindName::LocalRun,
            Self::RunDeniedCalls(_) => EntityKindName::RunDeniedCalls,
            Self::ScreenRun(_) => EntityKindName::ScreenRun,
            Self::AppControlRun(_) => EntityKindName::AppControlRun,
            Self::ScreenGeneration(_) => EntityKindName::ScreenGeneration,
            Self::ScreenMove(_) => EntityKindName::ScreenMove,
            Self::StandingAdmission(_) => EntityKindName::StandingAdmission,
            Self::StandingWork(_) => EntityKindName::StandingWork,
        }
    }

    /// Encodes compact JSON with recursively sorted object keys.
    pub(crate) fn encode(&self, entity_id: &str) -> Result<String, EntityDtoError> {
        self.validate_identity(entity_id)?;
        self.validate_security(entity_id)?;
        let value = serde_json::to_value(self).map_err(|error| EntityDtoError::Json {
            kind: self.kind(),
            entity_id: entity_id.to_owned(),
            message: error.to_string(),
        })?;
        Ok(serde_json::to_string(&sort_json(value)).expect("JSON values serialize"))
    }

    #[allow(dead_code)]
    pub(crate) fn decode(
        kind: EntityKindName,
        entity_id: &str,
        dto_version: u16,
        data_json: &str,
    ) -> Result<Self, EntityDtoError> {
        if dto_version != ENTITY_DTO_VERSION {
            return Err(EntityDtoError::Version {
                expected: ENTITY_DTO_VERSION,
                actual: dto_version,
            });
        }
        let payload = match kind {
            EntityKindName::SpaceSettings => {
                Self::SpaceSettings(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::User => Self::User(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Bot => Self::Bot(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Computer => Self::Computer(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Chat => Self::Chat(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Group => Self::Group(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Provider => Self::Provider(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Model => Self::Model(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Rule => Self::Rule(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Skill => Self::Skill(decode_json(kind, entity_id, data_json)?),
            EntityKindName::McpServer => Self::McpServer(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Plugin => Self::Plugin(decode_json(kind, entity_id, data_json)?),
            EntityKindName::VaultEntry => {
                Self::VaultEntry(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::Memory => Self::Memory(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Board => Self::Board(decode_json(kind, entity_id, data_json)?),
            EntityKindName::ActiveRun => Self::ActiveRun(decode_json(kind, entity_id, data_json)?),
            EntityKindName::RunReply => Self::RunReply(decode_json(kind, entity_id, data_json)?),
            EntityKindName::RunSteer => Self::RunSteer(decode_json(kind, entity_id, data_json)?),
            EntityKindName::RunAnswer => Self::RunAnswer(decode_json(kind, entity_id, data_json)?),
            EntityKindName::ReplySeq => Self::ReplySeq(decode_json(kind, entity_id, data_json)?),
            EntityKindName::WaitSkip => Self::WaitSkip(decode_json(kind, entity_id, data_json)?),
            EntityKindName::Question => Self::Question(decode_json(kind, entity_id, data_json)?),
            EntityKindName::VaultRequest => {
                Self::VaultRequest(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::NotificationMute => {
                Self::NotificationMute(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::InFlightMode => {
                Self::InFlightMode(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::UserApprovalMode => {
                Self::UserApprovalMode(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::PrimaryBot => {
                Self::PrimaryBot(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::PrimaryBotInitialized => {
                Self::PrimaryBotInitialized(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::VaultUse => Self::VaultUse(decode_json(kind, entity_id, data_json)?),
            EntityKindName::VaultLastUse => {
                Self::VaultLastUse(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::FirstUse => Self::FirstUse(decode_json(kind, entity_id, data_json)?),
            EntityKindName::ScriptRun => Self::ScriptRun(decode_json(kind, entity_id, data_json)?),
            EntityKindName::McpCall => Self::McpCall(decode_json(kind, entity_id, data_json)?),
            EntityKindName::OwnerComputer => {
                Self::OwnerComputer(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::ComputerGrant => {
                Self::ComputerGrant(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::LocalRun => Self::LocalRun(decode_json(kind, entity_id, data_json)?),
            EntityKindName::RunDeniedCalls => {
                Self::RunDeniedCalls(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::ScreenRun => Self::ScreenRun(decode_json(kind, entity_id, data_json)?),
            EntityKindName::AppControlRun => {
                Self::AppControlRun(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::ScreenGeneration => {
                Self::ScreenGeneration(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::ScreenMove => {
                Self::ScreenMove(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::StandingAdmission => {
                Self::StandingAdmission(decode_json(kind, entity_id, data_json)?)
            }
            EntityKindName::StandingWork => {
                Self::StandingWork(decode_json(kind, entity_id, data_json)?)
            }
        };
        if payload.kind() != kind {
            return Err(identity_error(
                kind,
                entity_id,
                "payload kind disagrees with its row",
            ));
        }
        payload.validate_identity(entity_id)?;
        payload.validate_security(entity_id)?;
        Ok(payload)
    }

    fn validate_security(&self, entity_id: &str) -> Result<(), EntityDtoError> {
        let invalid = |message: &str| EntityDtoError::Security {
            kind: self.kind(),
            entity_id: entity_id.to_owned(),
            message: message.to_owned(),
        };
        match self {
            Self::VaultEntry(dto) => match dto.bots.as_ref() {
                None => Err(invalid("a Vault entry names the Bots it allows")),
                Some(VaultBots::All) => Ok(()),
                Some(VaultBots::Chosen(bots))
                    if bots.len() <= 64
                        && bots
                            .iter()
                            .copied()
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                            == bots.len() =>
                {
                    Ok(())
                }
                Some(VaultBots::Chosen(_)) => Err(invalid(
                    "a Vault entry must allow all Bots or a unique list of at most 64",
                )),
            },
            Self::McpServer(dto) => validate_mcp_scope(self.kind(), dto.scope, dto.user, entity_id),
            Self::Skill(dto) => match dto.library {
                SkillLibrary::Space if dto.bot.is_none() => Ok(()),
                SkillLibrary::Bot if dto.bot.is_some() => Ok(()),
                _ => Err(invalid("a Skill library and Bot identity must agree")),
            },
            _ => Ok(()),
        }
    }

    fn validate_identity(&self, entity_id: &str) -> Result<(), EntityDtoError> {
        let kind = self.kind();
        let invalid =
            || identity_error(kind, entity_id, "payload identity does not match entity_id");
        match self {
            Self::SpaceSettings(_) => {
                if entity_id != "singleton" {
                    return Err(invalid());
                }
            }
            Self::User(dto) => check_id(kind, entity_id, dto.id)?,
            Self::Bot(dto) => check_id(kind, entity_id, dto.id)?,
            Self::Computer(dto) => check_id(kind, entity_id, dto.id)?,
            Self::Chat(dto) => check_id(kind, entity_id, dto.id)?,
            Self::Group(dto) => check_id(kind, entity_id, dto.id)?,
            Self::Provider(dto) => check_id(kind, entity_id, dto.id)?,
            Self::Model(dto) => check_id(kind, entity_id, dto.id)?,
            Self::Rule(dto) => check_id(kind, entity_id, dto.rule)?,
            Self::Skill(dto) => check_id(kind, entity_id, dto.id)?,
            Self::McpServer(dto) => check_id(kind, entity_id, dto.server)?,
            Self::Plugin(dto) => check_id(kind, entity_id, dto.plugin)?,
            Self::VaultEntry(dto) => check_id(kind, entity_id, dto.entry)?,
            Self::Memory(dto) => check_id(kind, entity_id, dto.memory)?,
            Self::Board(dto) => check_id(kind, entity_id, dto.board)?,
            Self::ActiveRun(dto) => check_id(kind, entity_id, dto.id)?,
            Self::RunReply(dto) => {
                let tuple = tuple(entity_id, 2)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.run)?;
                check_tuple_u32(kind, entity_id, &tuple[1], dto.ordinal)?;
                if dto.reply.run != dto.run {
                    return Err(invalid());
                }
            }
            Self::RunSteer(dto) => {
                let tuple = tuple(entity_id, 2)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.run)?;
                check_tuple_u32(kind, entity_id, &tuple[1], dto.ordinal)?;
            }
            Self::RunAnswer(dto) => {
                let tuple = tuple(entity_id, 3)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.run)?;
                check_tuple_u32(kind, entity_id, &tuple[1], dto.step)?;
                check_tuple_string(kind, entity_id, &tuple[2], &dto.call)?;
            }
            Self::ReplySeq(dto) => {
                let tuple = tuple(entity_id, 2)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.run)?;
                check_tuple_u32(kind, entity_id, &tuple[1], dto.step)?;
            }
            Self::WaitSkip(dto) => {
                let tuple = tuple(entity_id, 2)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.run)?;
                check_tuple_u32(kind, entity_id, &tuple[1], dto.ordinal)?;
            }
            Self::Question(dto) => check_id(kind, entity_id, dto.question)?,
            Self::VaultRequest(dto) => check_id(kind, entity_id, dto.request)?,
            Self::NotificationMute(dto) => {
                let tuple = tuple(entity_id, 2)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.user)?;
                if tuple[1] != serde_json::to_value(dto.scope).expect("scope serializes") {
                    return Err(invalid());
                }
            }
            Self::InFlightMode(dto) => check_id(kind, entity_id, dto.user)?,
            Self::UserApprovalMode(dto) => check_id(kind, entity_id, dto.user)?,
            Self::PrimaryBot(dto) => check_id(kind, entity_id, dto.user)?,
            Self::PrimaryBotInitialized(dto) => check_id(kind, entity_id, dto.user)?,
            Self::VaultUse(dto) => {
                let tuple = tuple(entity_id, 2)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.entry)?;
                check_tuple_id(kind, entity_id, &tuple[1], dto.computer)?;
            }
            Self::VaultLastUse(dto) => check_id(kind, entity_id, dto.entry)?,
            Self::FirstUse(dto) => {
                let tuple = tuple(entity_id, 3)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.bot)?;
                check_tuple_id(kind, entity_id, &tuple[1], dto.user)?;
                check_tuple_id(kind, entity_id, &tuple[2], dto.computer)?;
            }
            Self::ScriptRun(dto) => {
                let tuple = tuple(entity_id, 4)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.bot)?;
                check_tuple_id(kind, entity_id, &tuple[1], dto.user)?;
                check_tuple_id(kind, entity_id, &tuple[2], dto.skill)?;
                check_tuple_string(kind, entity_id, &tuple[3], &dto.script)?;
            }
            Self::McpCall(dto) => {
                let tuple = tuple(entity_id, 4)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.bot)?;
                check_tuple_id(kind, entity_id, &tuple[1], dto.user)?;
                check_tuple_id(kind, entity_id, &tuple[2], dto.server)?;
                check_tuple_string(kind, entity_id, &tuple[3], &dto.tool)?;
            }
            Self::OwnerComputer(dto) => {
                let tuple = tuple(entity_id, 2)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.owner)?;
                check_tuple_id(kind, entity_id, &tuple[1], dto.computer)?;
            }
            Self::ComputerGrant(dto) => {
                let tuple = tuple(entity_id, 2)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.computer)?;
                check_tuple_id(kind, entity_id, &tuple[1], dto.bot)?;
            }
            Self::LocalRun(dto) => check_id(kind, entity_id, dto.run)?,
            Self::RunDeniedCalls(dto) => check_id(kind, entity_id, dto.run)?,
            Self::ScreenRun(dto) => check_id(kind, entity_id, dto.run)?,
            Self::AppControlRun(dto) => {
                let tuple = tuple(entity_id, 2)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.run)?;
                check_tuple_id(kind, entity_id, &tuple[1], dto.computer)?;
            }
            Self::ScreenGeneration(dto) => {
                let tuple = tuple(entity_id, 2)?;
                check_tuple_id(kind, entity_id, &tuple[0], dto.computer)?;
                check_tuple_option_id(kind, entity_id, &tuple[1], dto.bot)?;
            }
            Self::ScreenMove(dto) => check_id(kind, entity_id, dto.bot)?,
            Self::StandingAdmission(dto) => check_id(kind, entity_id, dto.run)?,
            Self::StandingWork(dto) => check_id(kind, entity_id, dto.work)?,
        }
        Ok(())
    }
}

#[allow(dead_code)]
fn decode_json<T: for<'de> Deserialize<'de>>(
    kind: EntityKindName,
    entity_id: &str,
    text: &str,
) -> Result<T, EntityDtoError> {
    serde_json::from_str(text).map_err(|error| EntityDtoError::Json {
        kind,
        entity_id: entity_id.to_owned(),
        message: error.to_string(),
    })
}

fn sort_json(value: Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| (key, sort_json(value)))
                .collect(),
        ),
        Value::Array(values) => Value::Array(values.into_iter().map(sort_json).collect()),
        other => other,
    }
}

pub(crate) fn tuple_json(parts: &[Value]) -> String {
    serde_json::to_string(parts).expect("tuple values serialize")
}

pub(crate) fn id_tuple_json(ids: &[Id]) -> String {
    tuple_json(
        &ids.iter()
            .map(|id| serde_json::to_value(id).expect("id serializes"))
            .collect::<Vec<_>>(),
    )
}

fn tuple(entity_id: &str, length: usize) -> Result<Vec<Value>, EntityDtoError> {
    let values =
        serde_json::from_str::<Vec<Value>>(entity_id).map_err(|error| EntityDtoError::Tuple {
            kind: EntityKindName::SpaceSettings,
            entity_id: entity_id.to_owned(),
            message: error.to_string(),
        })?;
    if values.len() != length {
        return Err(EntityDtoError::Tuple {
            kind: EntityKindName::SpaceSettings,
            entity_id: entity_id.to_owned(),
            message: format!("expected {length} tuple elements, found {}", values.len()),
        });
    }
    Ok(values)
}

fn check_id(kind: EntityKindName, entity_id: &str, id: Id) -> Result<(), EntityDtoError> {
    let parsed = entity_id
        .parse::<Id>()
        .map_err(|error| EntityDtoError::Identity {
            kind,
            entity_id: entity_id.to_owned(),
            message: error.to_string(),
        })?;
    if parsed != id {
        return Err(identity_error(kind, entity_id, "identifier mismatched"));
    }
    Ok(())
}

fn check_tuple_id(
    kind: EntityKindName,
    entity_id: &str,
    value: &Value,
    id: Id,
) -> Result<(), EntityDtoError> {
    let parsed = value.as_str().and_then(|text| text.parse::<Id>().ok());
    if parsed != Some(id) || value.as_str() != Some(id.to_string().as_str()) {
        return Err(identity_error(
            kind,
            entity_id,
            "identifier is not canonical or mismatched",
        ));
    }
    Ok(())
}

fn check_tuple_option_id(
    kind: EntityKindName,
    entity_id: &str,
    value: &Value,
    id: Option<Id>,
) -> Result<(), EntityDtoError> {
    match (value, id) {
        (Value::Null, None) => Ok(()),
        (Value::String(_), Some(id)) => check_tuple_id(kind, entity_id, value, id),
        _ => Err(identity_error(
            kind,
            entity_id,
            "optional identifier mismatched",
        )),
    }
}

fn check_tuple_u32(
    kind: EntityKindName,
    entity_id: &str,
    value: &Value,
    expected: u32,
) -> Result<(), EntityDtoError> {
    if value.as_u64() != Some(u64::from(expected)) {
        return Err(identity_error(kind, entity_id, "tuple number mismatched"));
    }
    Ok(())
}

fn check_tuple_string(
    kind: EntityKindName,
    entity_id: &str,
    value: &Value,
    expected: &str,
) -> Result<(), EntityDtoError> {
    if value.as_str() != Some(expected) {
        return Err(identity_error(kind, entity_id, "tuple string mismatched"));
    }
    Ok(())
}

fn identity_error(kind: EntityKindName, entity_id: &str, message: &str) -> EntityDtoError {
    EntityDtoError::Identity {
        kind,
        entity_id: entity_id.to_owned(),
        message: message.to_owned(),
    }
}

fn validate_mcp_scope(
    kind: EntityKindName,
    scope: McpScope,
    user: Option<Id>,
    entity_id: &str,
) -> Result<(), EntityDtoError> {
    let valid = match scope {
        McpScope::Space => user.is_none(),
        McpScope::User => user.is_some(),
    };
    if valid {
        Ok(())
    } else {
        Err(EntityDtoError::Security {
            kind,
            entity_id: entity_id.to_owned(),
            message: "an MCP scope and User identity must agree".to_owned(),
        })
    }
}

/// A DTO could not be encoded or decoded as trustworthy cache data.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub(crate) enum EntityDtoError {
    #[error("entity {kind:?} {entity_id} has invalid JSON: {message}")]
    Json {
        kind: EntityKindName,
        entity_id: String,
        message: String,
    },
    #[error("entity DTO version {actual} is not supported (expected {expected})")]
    Version { expected: u16, actual: u16 },
    #[error("entity {kind:?} {entity_id} has an invalid tuple key: {message}")]
    Tuple {
        kind: EntityKindName,
        entity_id: String,
        message: String,
    },
    #[error("entity {kind:?} {entity_id} has an invalid identity: {message}")]
    Identity {
        kind: EntityKindName,
        entity_id: String,
        message: String,
    },
    #[error("entity {kind:?} {entity_id} has invalid security fields: {message}")]
    Security {
        kind: EntityKindName,
        entity_id: String,
        message: String,
    },
}
