//! Versioned internal persistence DTOs for canonical JSON columns.
//!
//! These are deliberately not the wire `*View` types. In particular they keep
//! the deterministic fields hidden by wire `#[serde(skip)]`, omit process-only
//! facts, and carry the ordinal of Vec-backed entities.

use neha::id::Id;
use neha::record::{ApprovalReason, ApprovalScope, Caution, PlanEntry, RunReply, RunStatus};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::state::{ApprovalReviewContext, ApprovalView, RunView, StepView};
use neha::usage::Usage;

const fn seq_zero() -> Seq {
    Seq::ZERO
}

fn default_run_answer_kind() -> RunAnswerKind {
    RunAnswerKind::Vault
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

fn default_approval_reason() -> ApprovalReason {
    ApprovalReason::Rule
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

        web_activities: Vec::new(),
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
        pub struct $name {
            $(
                #[serde(default $(= $default)?)]
                pub $field: $ty,
            )*
            $(
                #[serde(default)]
                pub $extra: $extra_ty,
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
pub struct SpaceSettingsDto {
    #[serde(default)]
    pub singleton: (),
    #[serde(default)]
    pub default_thinking: Option<neha::surface::ThinkingLevel>,
    #[serde(default)]
    pub review_model: Option<Id>,
    #[serde(default)]
    pub welcome_bot_setting: Option<bool>,
    #[serde(default, alias = "standing_work_paused")]
    pub automations_paused: bool,
    #[serde(default)]
    pub allow_personal_providers_setting: Option<bool>,
    /// The Space's web search configuration; absent reads as automatic mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search: Option<neha::surface::StoredWebSearchConfig>,
    #[serde(default)]
    pub desktop_quotas: Option<(u32, u32)>,
    /// The Space's concurrency overrides, when an Admin set them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<neha::config::SpaceLimitsOverride>,
    #[serde(default)]
    pub user_order: Vec<Id>,
    #[serde(default)]
    pub computer_order: Vec<Id>,
    #[serde(default)]
    pub group_order: Vec<Id>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccessDto {
    #[serde(default)]
    pub full_access: bool,
    #[serde(default)]
    pub grants: Vec<String>,
    #[serde(default)]
    pub read_grants: Vec<String>,
    #[serde(default)]
    pub cwd_writable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub computers: Vec<neha::record::RunComputerAccess>,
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
pub struct ActiveRunDto {
    #[serde(default)]
    pub id: Id,
    #[serde(default)]
    pub chat: Id,
    #[serde(default)]
    pub bot: Id,
    #[serde(default)]
    pub acting: Id,
    #[serde(default)]
    pub command: Id,
    #[serde(default)]
    pub settles_command: bool,
    #[serde(default)]
    pub allow_silent: bool,
    #[serde(default)]
    pub origin: neha::record::RunOrigin,
    /// Whether the Run was queued from an owner-watched conversation.
    #[serde(default)]
    pub origin_attended: bool,
    /// The Schedule Automation a derived Subagent or Delivery came from.
    #[serde(default, alias = "origin_standing_work")]
    pub origin_automation: Option<Id>,
    #[serde(default, alias = "standing_work")]
    pub automation: Option<Id>,
    #[serde(default)]
    pub quiet: bool,
    #[serde(default, alias = "standing_command")]
    pub automation_command: Option<String>,
    #[serde(default, alias = "standing_interval")]
    pub automation_interval: Option<u64>,
    #[serde(default, alias = "standing_generation")]
    pub automation_generation: Option<u64>,
    #[serde(default, alias = "standing_scheduled_at")]
    pub automation_scheduled_at: Option<Timestamp>,
    #[serde(default, alias = "standing_manual")]
    pub automation_manual: bool,
    #[serde(default, alias = "standing_instruction")]
    pub automation_instruction: Option<String>,
    #[serde(default)]
    pub session_time_zone: Option<String>,
    /// The UI locale the User reads, when the Run was queued from a Client.
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub queued_at: Option<Timestamp>,
    #[serde(default)]
    pub budget_deadline: Option<Timestamp>,
    #[serde(default)]
    pub message: Id,
    #[serde(default)]
    pub thread_id: Option<Id>,
    #[serde(default)]
    pub subagent: Option<Id>,
    #[serde(default)]
    pub subagent_title: Option<String>,
    #[serde(default)]
    pub subagent_parent: Option<Id>,
    #[serde(default)]
    pub input: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub delivered: bool,
    #[serde(default = "seq_zero")]
    pub seq: Seq,
    #[serde(default)]
    pub started: Option<Seq>,
    #[serde(default)]
    pub started_at: Option<Timestamp>,
    #[serde(default = "default_run_status")]
    pub status: RunStatus,
    #[serde(default)]
    pub reply: Option<Id>,
    #[serde(default)]
    pub usage: Option<Usage>,
    #[serde(default = "seq_zero")]
    pub usage_seq: Seq,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub approval: Option<Id>,
    #[serde(default)]
    pub vault_request: Option<Id>,
    #[serde(default)]
    pub question: Option<Id>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub cwd_writable: bool,
    #[serde(default)]
    pub cwd_configured: bool,
    #[serde(default)]
    pub once_grant: Option<String>,
    #[serde(default)]
    pub once_read_grant: Option<String>,
    #[serde(default)]
    pub computer: Option<Id>,
    #[serde(default)]
    pub access: Option<AccessDto>,
    #[serde(default)]
    pub plan: Vec<PlanEntry>,
    /// Whether the finished Run read external untrusted text. A record written
    /// before the field existed keeps `None`, which a reader treats as tainted.
    #[serde(default)]
    pub tainted: Option<bool>,
    /// Whether the Run read content from outside its Computer.
    #[serde(default)]
    pub external_taint: Option<bool>,
    #[serde(default)]
    pub waiting: Option<crate::state::RunWaitView>,
    #[serde(default)]
    pub run_observation: Option<u64>,
    #[serde(default)]
    #[serde(deserialize_with = "deserialize_run_decision")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_decision: Option<Option<u64>>,
    #[serde(default)]
    pub observation_required: bool,
    #[serde(default)]
    pub resume_note: Option<String>,
    #[serde(default)]
    pub handoff: bool,
    #[serde(default)]
    pub handoff_since: Option<Seq>,
    #[serde(default)]
    pub handoff_observed: bool,
    #[serde(default)]
    pub attended: bool,
    #[serde(default)]
    pub handed_off: bool,
    #[serde(default)]
    pub addressed_by_steer: bool,
    #[serde(default)]
    pub usage_total: Option<Usage>,
    #[serde(default)]
    pub usage_replies: Vec<u32>,
    #[serde(default)]
    pub usage_steps: Vec<u32>,
    #[serde(default)]
    pub message_app_context_seq: Option<Seq>,
    #[serde(default)]
    pub message_app_context: Vec<neha::record::AppContextEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity: Option<Timestamp>,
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
            origin_attended: source.origin_attended,
            origin_automation: source.origin_automation,
            automation: source.automation,
            quiet: source.quiet,
            automation_command: source.automation_command.clone(),
            automation_interval: source.automation_interval,
            automation_generation: source.automation_generation,
            automation_scheduled_at: source.automation_scheduled_at,
            automation_manual: source.automation_manual,
            automation_instruction: source.automation_instruction.clone(),
            session_time_zone: source.session_time_zone.clone(),
            locale: source.locale.clone(),
            queued_at: source.queued_at,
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
            external_taint: source.external_taint,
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
    web_activities: Vec<neha::model::WebActivityRecord> = "Default::default",
    skipped: Vec<neha::record::SkippedCall> = "Default::default",
} + run: Id);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunReplyDto {
    #[serde(default)]
    pub run: Id,
    #[serde(default)]
    pub ordinal: u32,
    #[serde(default = "empty_run_reply")]
    pub reply: RunReply,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunSteerDto {
    #[serde(default)]
    pub run: Id,
    #[serde(default)]
    pub ordinal: u32,
    #[serde(default)]
    pub message: Id,
    #[serde(default)]
    pub message_seq: Option<Seq>,
    #[serde(default)]
    pub app_context: Vec<neha::record::AppContextEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunAnswerKind {
    Vault,
    Memory,
    Plan,
    Subagent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunAnswerDto {
    #[serde(default)]
    pub run: Id,
    #[serde(default)]
    pub step: u32,
    #[serde(default)]
    pub call: String,
    #[serde(default = "default_run_answer_kind")]
    pub kind: RunAnswerKind,
    #[serde(default)]
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplySeqDto {
    #[serde(default)]
    pub run: Id,
    #[serde(default)]
    pub step: u32,
    #[serde(default = "seq_zero")]
    pub seq: Seq,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaitSkipDto {
    #[serde(default)]
    pub run: Id,
    #[serde(default)]
    pub ordinal: u32,
    #[serde(default = "empty_skipped_call")]
    pub skipped: neha::record::SkippedCall,
}

copy_dto!(ApprovalCardDto, ApprovalView {
    approval: Id = "Default::default",
    run: Id = "Default::default",
    bot: Id = "Default::default",
    computer: Id = "Default::default",
    transfer_from: Option<Id> = "Default::default",
    app: Option<neha::record::ApprovalApp> = "Default::default",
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
    mcp_url_plan: Option<neha::record::PinnedMcpUrlApproval> = "Default::default",
    cautions: Vec<Caution> = "Default::default",
    decided: Option<bool> = "Default::default",
    expires_at: Option<Timestamp> = "Default::default",
    review_reason: Option<String> = "Default::default",
    review_context: Option<ApprovalReviewContext> = "Default::default",
    review_unavailable: bool = "Default::default",
    review_failed: bool = "Default::default",
    http_fill_origin: Option<String> = "Default::default",
    outgoing_draft: Option<neha::record::OutgoingDraft> = "Default::default",
    decided_outgoing_draft: Option<neha::record::OutgoingDraftValues> = "Default::default",
    expired: bool = "Default::default",
    handoff: bool = "Default::default",
    seq: Seq = "seq_zero",
});
