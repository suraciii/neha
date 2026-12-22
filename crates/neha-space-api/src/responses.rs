//! The typed answers of the command surface.
//!
//! Every command a client may send has one result type here. The type is the
//! single source of the client's view of that answer: `with_command_results!`
//! lists the command-to-type pairs, and `neha-wire` turns the list into the
//! generated `CommandResultMap` the browser and the command line read.
//!
//! The Space still builds most answers from its projections, so a type states
//! the shape the client may rely on rather than re-encoding the store. The
//! optional fields are the ones a reader written before them omits; a required
//! field is one every answer carries.

use neha::deployment::DeploymentMode;
use neha::flags::{FlagReason, FlagStage, LabsScope};
use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use neha::record::{
    ApprovalReason, BotAccess, GroupPrincipal, GroupRole, InFlightMode, NotificationScope,
    PlanEntry, QuestionDecision, RuleEffect, RunOrigin, RunStatus, SkillLibrary, StandingOutcome,
    TaskState,
};
use neha::seq::Seq;
pub use neha::ssh::SshProbeResult;
use neha::surface::{
    BotPicture, BotResponseMode, ModelOverrides, ModelSource, ProviderDiscoveryMode,
    ProviderProtocol, Thinking, ThinkingLevel,
};
pub use neha::surface::{McpOAuthClientSource, McpOAuthClientView};
use neha::template::{BotTemplateSummary, TemplateSecretHit};
use neha::time::Timestamp;
use neha::usage::{ProviderScope, Usage};
use neha::vault::{VaultBots, VaultKind, VaultSchema, VaultTemplate, VaultVariable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;

use crate::state::{
    ApprovalAudienceView, ApprovalExceptionView, BotUsage, BotView, ChatView, ComputerView,
    MessageView, PageView, QuestionView, RuleView, RunWaitView, StandingWorkView, UserView,
};

/// Writes the command-to-result list through `$callback`.
///
/// `neha-wire` invokes this macro with its build paths; this crate invokes it to
/// build the validator and its tests. The list below is the one authoritative
/// copy, so the generator and the check cannot name different types.
#[macro_export]
macro_rules! with_command_results {
    ($callback:ident $(, $($args:tt)+)?) => {
        $callback! {
            [$($($args)+)?]
            "notification_list" => $crate::responses::NotificationListResult,
            "notification_mute" => $crate::responses::NotificationMuteResult,
            "preference_list" => $crate::responses::PreferenceListResult,
            "preference_set" => $crate::responses::PreferenceSetResult,
            "preference_approval_mode_set" => $crate::responses::PreferenceApprovalModeSetResult,
            "approval_exception_add" => $crate::responses::ApprovalExceptionsResult,
            "approval_exception_remove" => $crate::responses::ApprovalExceptionsResult,
            "approval_exception_toggle" => $crate::responses::ApprovalExceptionsResult,
            "space_review_model_set" => $crate::responses::SpaceReviewModelSetResult,
            "presence_report" => $crate::responses::PresenceReportResult,
            "standing_work_list" => ::std::vec::Vec<$crate::state::StandingWorkView>,
            "standing_work_create" => $crate::responses::StandingWorkCreateResult,
            "standing_work_update" => $crate::responses::StandingWorkUpdateResult,
            "standing_work_remove" => $crate::responses::StandingWorkRemoveResult,
            "standing_work_run" => $crate::responses::StandingWorkRunResult,
            "standing_work_history" => ::std::vec::Vec<$crate::state::StandingWorkFireView>,
            "provider_add" => $crate::responses::ProviderWriteResult,
            "provider_connect" => $crate::responses::ProviderWriteResult,
            "provider_refresh" => $crate::responses::ProviderRefreshResult,
            "provider_edit" => $crate::responses::ProviderEditResult,
            "provider_remove" => $crate::responses::ProviderKeyResult,
            "catalog_list" => ::std::vec::Vec<$crate::responses::CatalogVendor>,
            "catalog_show" => $crate::responses::CatalogPreview,
            "catalog_search" => ::std::vec::Vec<$crate::responses::CatalogModelMatch>,
            "catalog_status" => $crate::catalog::CatalogStatus,
            "catalog_refresh" => $crate::catalog::CatalogRefresh,
            "provider_list" => ::std::vec::Vec<$crate::state::ProviderView>,
            "model_list" => ::std::vec::Vec<$crate::state::ModelView>,
            "model_default" => $crate::responses::ModelDefaultResult,
            "model_set" => $crate::responses::ProviderModelsUpdatedResult,
            "model_set_enabled" => $crate::responses::ModelSetEnabledResult,
            "model_reset" => $crate::responses::ProviderModelsUpdatedResult,
            "provider_preview" => $crate::responses::ProviderPreviewResult,
            "provider_test" => $crate::responses::ProviderTestResult,
            "usage_summary" => ::neha::surface::UsageSummaryResult,
            "quota_status" => ::neha::surface::QuotaStatusResult,
            "space_quota_get" => ::neha::surface::SpaceQuotaGetResult,
            "space_quota_default_set" => ::neha::surface::SpaceQuotaGetResult,
            "space_quota_member_set" => ::neha::surface::SpaceQuotaGetResult,
            "computer_add" => $crate::state::ComputerView,
            "computer_list" => ::std::vec::Vec<$crate::state::ComputerView>,
            "computer_create" => $crate::state::ComputerView,
            "computer_update" => $crate::state::ComputerView,
            "computer_execution_policy_set" => $crate::state::ComputerView,
            "computer_permission_request" => $crate::responses::ComputerPermissionRequestResult,
            "computer_mcp_config_get" => $crate::responses::ComputerMcpConfigResult,
            "computer_mcp_config_set" => $crate::responses::ComputerMcpConfigResult,
            "computer_rename" => $crate::state::ComputerView,
            "computer_reset" => $crate::responses::ComputerResetResult,
            "computer_revoke" => $crate::state::ComputerView,
            "computer_grant_add" => $crate::responses::ComputerGrantResult,
            "computer_grant_remove" => $crate::responses::ComputerGrantResult,
            "computer_capabilities" => $crate::responses::ComputerCapability,
            "process_session_list" => ::neha::surface::ProcessSessionListResult,
            "process_session_inspect" => ::neha::surface::ProcessSessionSnapshot,
            "process_session_stop" => ::neha::surface::ProcessSessionStopResult,
            "computer_wake" => $crate::responses::ComputerMachineResult,
            "computer_stop" => $crate::responses::ComputerMachineResult,
            "computer_admin_inventory" => $crate::responses::ComputerAdminInventory,
            "computer_admin_stop" => $crate::responses::ComputerMachineResult,
            "computer_delete" => $crate::responses::ComputerDeleteResult,
            "computer_ssh_probe" => $crate::responses::SshProbeResult,
            "computer_ssh_create" => $crate::state::ComputerView,
            "computer_ssh_update" => $crate::state::ComputerView,
            "bot_create" => $crate::responses::BotCreateResult,
            "bot_update" => $crate::responses::BotUpdateResult,
            "bot_sharing" => $crate::responses::BotSharingResult,
            "bot_delete" => $crate::responses::BotDeleteResult,
            "bot_move" => $crate::responses::BotMoveResult,
            "bot_list" => ::std::vec::Vec<$crate::responses::BotListEntry>,
            "bot_show" => $crate::responses::BotShowResult,
            "bot_template_export" => $crate::responses::BotTemplateExportResult,
            "bot_template_preview" => $crate::responses::BotTemplatePreviewResult,
            "bot_template_import" => $crate::responses::BotTemplateImportResult,
            "bot_template_publish" => $crate::responses::BotTemplatePublishResult,
            "bot_template_status" => $crate::responses::BotTemplateStatusResult,
            "bot_template_revoke" => $crate::responses::BotTemplateRevokeResult,
            "chat_list" => ::std::vec::Vec<$crate::state::ChatListEntry>,
            "conversation_list" => ::std::vec::Vec<$crate::state::ConversationView>,
            "group_create" => $crate::responses::GroupCreateResult,
            "group_update" => $crate::responses::GroupUpdateResult,
            "group_list" => ::std::vec::Vec<$crate::state::GroupView>,
            "group_show" => $crate::state::GroupView,
            "group_grant_set" => $crate::responses::GroupGrantSetResult,
            "group_grant_revoke" => $crate::responses::GroupGrantRevokeResult,
            "group_bot_subscribe" => $crate::responses::GroupBotSubscribeResult,
            "group_threads_list" => ::std::vec::Vec<$crate::state::ThreadSummary>,
            "group_member_add" => $crate::responses::GroupMemberResult,
            "group_member_remove" => $crate::responses::GroupMemberResult,
            "group_leave" => $crate::responses::GroupLeaveResult,
            "group_delete" => $crate::responses::GroupDeleteResult,
            "task_create" => $crate::responses::TaskCreateResult,
            "task_promote" => $crate::responses::TaskPromoteResult,
            "task_update" => $crate::responses::TaskUpdateResult,
            "task_list" => ::std::vec::Vec<$crate::state::TaskView>,
            "task_show" => $crate::state::TaskView,
            "task_cancel" => $crate::responses::TaskStateResult,
            "task_reopen" => $crate::responses::TaskStateResult,
            "board_create" => $crate::responses::BoardResult,
            "board_grant_set" => $crate::responses::BoardResult,
            "board_grant_revoke" => $crate::responses::BoardResult,
            "board_archive" => $crate::responses::BoardResult,
            "board_canvas_save" => $crate::responses::GroupCanvasSaveResult,
            "board_library" => $crate::responses::BoardLibraryResult,
            "board_file_delete" => $crate::responses::BoardFileDeleteResult,
            "board_update" => $crate::responses::BoardResult,
            "board_delete" => $crate::responses::BoardResult,
            "board_list" => ::std::vec::Vec<$crate::state::BoardView>,
            "board_show" => $crate::state::BoardView,
            "group_canvas_save" => $crate::responses::GroupCanvasSaveResult,
            "chat_open" => $crate::responses::ChatOpenResult,
            "file_list" => ::std::vec::Vec<::neha::surface::FileSummary>,
            "page_show" => $crate::state::PageView,
            "page_library" => ::neha::surface::PageLibraryView,
            "page_sharing" => $crate::responses::PageWriteResult,
            "page_rename" => $crate::responses::PageWriteResult,
            "page_delete" => $crate::responses::PageDeleteResult,
            "page_public_link_enable" => $crate::responses::PageWriteResult,
            "page_public_link_revoke" => $crate::responses::PageWriteResult,
            "library_pin_set" => $crate::responses::LibraryPinSetResult,
            "chat_read" => $crate::responses::MessagePage,
            "conversation_read" => $crate::responses::MessagePage,
            "search" => ::neha::surface::SearchResults,
            "message_send" => ::neha::surface::MessageSendResult,
            "run_show" => $crate::responses::RunShowResult,
            "run_stop" => $crate::responses::RunStopResult,
            "run_list" => ::neha::surface::RunListResult,
            "run_trace" => ::neha::surface::RunTraceResult,
            "run_item_detail" => ::neha::surface::RunItemDetailResult,
            "subagent_list" => $crate::responses::SubagentListResult,
            "subagent_show" => $crate::responses::SubagentShowResult,
            "subagent_stop" => $crate::responses::SubagentStopResult,
            "attention_list" => $crate::responses::AttentionListResult,
            "chat_suggestions" => $crate::responses::ChatSuggestionsResult,
            "digest_snapshot" => $crate::responses::DigestSnapshotResult,
            "digest_ack" => $crate::responses::DigestAckResult,
            "approval_list" => ::std::vec::Vec<$crate::responses::ApprovalCard>,
            "approval_decide" => $crate::responses::ApprovalDecisionResult,
            "question_decide" => $crate::responses::QuestionDecideResult,
            "question_list" => ::std::vec::Vec<$crate::state::QuestionView>,
            "takeover_decide" => $crate::responses::TakeoverDecision,
            "control_release" => $crate::responses::ControlReleaseResult,
            "rule_list" => ::std::vec::Vec<$crate::responses::Rule>,
            "rule_add" => $crate::responses::RuleAddResult,
            "rule_remove" => $crate::responses::RuleRemoveResult,
            "skill_add" => $crate::responses::SkillAddResult,
            "skill_list" => ::std::vec::Vec<$crate::responses::Skill>,
            "skill_detail" => $crate::responses::SkillDetail,
            "skill_update" => $crate::responses::SkillUpdateSummary,
            "skill_remove" => $crate::responses::SkillRemoveResult,
            "bot_skill_enable" => $crate::responses::BotSkillResult,
            "bot_skill_disable" => $crate::responses::BotSkillResult,
            "mcp_add" => $crate::responses::McpAddResult,
            "mcp_list" => ::std::vec::Vec<$crate::responses::McpServer>,
            "mcp_tools" => $crate::responses::McpToolsResult,
            "mcp_app_call" => $crate::responses::McpAppCallResult,
            "mcp_app_resource" => $crate::responses::McpAppResourceResult,
            "mcp_remove" => $crate::responses::McpRemoveResult,
            "mcp_connect" => $crate::responses::McpConnectResult,
            "mcp_sign_in_start" => $crate::responses::McpSignInStartResult,
            "mcp_sign_in_status" => $crate::responses::McpSignInStatusResult,
            "mcp_sign_in_finish" => $crate::responses::McpSignInStatusResult,
            "mcp_oauth_client_set" => $crate::responses::McpOAuthClientResult,
            "mcp_oauth_client_clear" => $crate::responses::McpOAuthClientResult,
            "mcp_oauth_info" => $crate::responses::McpOAuthInfoResult,
            "bot_mcp_enable" => $crate::responses::BotMcpResult,
            "bot_mcp_disable" => $crate::responses::BotMcpResult,
            "plugin_install_pinned" => $crate::responses::PluginInstallResult,
            "plugin_detail" => $crate::plugins::PackageView,
            "plugin_preview" => $crate::plugins::PackageView,
            "plugin_browse" => $crate::plugins::PackageBrowseView,
            "plugin_preview_index" => $crate::plugins::PackageView,
            "plugin_install_index" => $crate::responses::PluginInstallResult,
            "plugin_preview_url" => $crate::plugins::UrlPreviewView,
            "plugin_install_url" => $crate::responses::PluginInstallResult,
            "public_directory_search" => $crate::plugins::DirectorySearchView,
            "plugin_list" => ::std::vec::Vec<$crate::responses::InstalledPackage>,
            "plugin_remove" => $crate::responses::PluginRemoveResult,
            "plugin_enable" => $crate::responses::PluginEnabledResult,
            "plugin_disable" => $crate::responses::PluginEnabledResult,
            "memory_list" => $crate::responses::MemoryListResult,
            "memory_save" => $crate::responses::MemorySaveResult,
            "memory_remove" => $crate::responses::MemoryRemoveResult,
            "vault_list" => $crate::responses::VaultList,
            "vault_set" => $crate::responses::VaultEntryResult,
            "vault_remove" => $crate::responses::VaultEntryResult,
            "vault_submit" => $crate::responses::VaultSubmitResult,
            "vault_submit_scoped" => $crate::responses::VaultSubmitResult,
            "vault_decline" => $crate::responses::VaultDeclineResult,
            "vault_update" => $crate::responses::VaultEntryResult,
            "vault_replace" => $crate::responses::VaultEntryResult,
            "user_list" => ::std::vec::Vec<$crate::state::UserView>,
            "space_settings" => $crate::responses::SpaceSettings,
            "space_info" => $crate::responses::SpaceInfoResult,
            "feature_flags" => $crate::responses::FeatureFlagsResult,
            "labs_set" => $crate::responses::LabsSetResult,
            "space_update" => $crate::responses::SpaceUpdateResult,
            "space_quotas_update" => $crate::responses::SpaceQuotasUpdateResult,
            "user_set_role" => $crate::responses::UserRoleResult,
            "user_transfer" => $crate::responses::UserRoleResult,
        }
    };
}

/// The Rust side of the generated `CommandResultMap`.
pub struct CommandResultMap;

impl CommandResultMap {
    /// Returns the Rust type name of one command's result, if the command is
    /// in the map.
    #[must_use]
    pub fn result_type(command: &str) -> Option<&'static str> {
        result_type(command)
    }
}

macro_rules! command_results_table {
    ([$($args:tt)*] $($name:literal => $ty:ty),* $(,)?) => {
        /// Every command the map names, in declaration order.
        pub fn commands() -> &'static [&'static str] {
            &[$($name),*]
        }

        /// Returns the Rust type name of one command's result.
        #[must_use]
        pub fn result_type(command: &str) -> Option<&'static str> {
            match command {
                $(
                    $name => Some(::core::any::type_name::<$ty>()),
                )*
                _ => None,
            }
        }

        /// Checks one handler answer against its declared result type.
        #[cfg(any(test, feature = "test-support"))]
        fn validate_declared(command: &str, result: &serde_json::Value) {
            match command {
                $(
                    $name => {
                        if let Err(error) = serde_json::from_value::<$ty>(result.clone()) {
                            panic!(
                                "the {command} result does not fit its declared type: {error}\n{}",
                                serde_json::to_string(result).unwrap_or_default()
                            );
                        }
                    }
                )*
                other => panic!("the command {other} has no declared result type"),
            }
        }
    };
}

crate::with_command_results!(command_results_table);

/// Checks one handler answer against the command's declared result type.
#[cfg(any(test, feature = "test-support"))]
pub fn validate(command: &str, result: &serde_json::Value) {
    validate_declared(command, result);
}

/// The wire name of one command, for tests and the debug result check.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn command_name(command: &neha::surface::CommandCall) -> Option<String> {
    serde_json::to_value(command).ok().and_then(|value| {
        value
            .get("name")
            .and_then(|name| name.as_str())
            .map(str::to_owned)
    })
}

/// One notification mute row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct NotificationMuteEntry {
    /// The Space, Group, or Bot the mute covers.
    pub scope: NotificationScope,
    /// Whether notifications for the scope are muted.
    pub muted: bool,
}

/// The caller's notification mutes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct NotificationListResult {
    /// Every mute the caller recorded.
    pub mutes: Vec<NotificationMuteEntry>,
}

/// The mute a `notification_mute` changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct NotificationMuteResult {
    /// The Space, Group, or Bot the mute covers.
    pub scope: NotificationScope,
    /// Whether notifications for the scope are now muted.
    pub muted: bool,
}

/// The caller's recorded sending preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PreferenceListResult {
    /// How the caller's next Message behaves while its Bot works.
    pub in_flight_mode: InFlightMode,
    /// How often the caller's Bots ask before acting.
    pub approval_mode: neha::record::ApprovalMode,
    /// Whether Auto review has an effective Model whose key or runtime it can call.
    pub auto_review_available: bool,
    /// The Space's explicit review Model choice, when one was recorded.
    ///
    /// A choice whose Model no longer resolves is still reported here.
    #[serde(default)]
    pub review_model_configured: Option<Id>,
    /// The Model Auto review selects and where that choice came from.
    ///
    /// It can be present while `auto_review_available` is false, when the
    /// selected Model's Provider key or runtime is unavailable.
    #[serde(default)]
    pub review_model_effective: Option<EffectiveReviewModel>,
    /// The caller's effective approval exceptions, the built-in payment
    /// exception first.
    #[serde(default)]
    pub approval_exceptions: Vec<ApprovalExceptionView>,
}

/// The Model Auto review uses and where that choice came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct EffectiveReviewModel {
    /// The Model.
    pub id: Id,
    /// The Model's name.
    pub name: String,
    /// Where the choice came from.
    pub source: ReviewModelSource,
}

/// Where Auto review's effective Model came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum ReviewModelSource {
    /// The Space's explicit recorded choice.
    Space,
    /// The deployment's configured review Model.
    Config,
    /// The Space's or Deployment's default Model.
    Default,
    /// The acting User's own Personal Model.
    Personal,
}

/// What a `space_review_model_set` chose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceReviewModelSetResult {
    /// The recorded choice, or null when the Space follows the automatic
    /// resolution again.
    pub model: Option<Id>,
}

/// The preference a `preference_set` changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PreferenceSetResult {
    /// The User whose preference changed.
    pub user: Id,
    /// The new mode.
    pub in_flight_mode: InFlightMode,
}

/// The approval preference a `preference_approval_mode_set` changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PreferenceApprovalModeSetResult {
    /// The User whose preference changed.
    pub user: Id,
    /// The new mode.
    pub approval_mode: neha::record::ApprovalMode,
}

/// The caller's effective approval exceptions after a change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ApprovalExceptionsResult {
    /// The caller's effective approval exceptions, the built-in payment
    /// exception first.
    pub approval_exceptions: Vec<ApprovalExceptionView>,
}

/// The empty answer of a presence report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PresenceReportResult {}

/// The Standing Work a creation added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct StandingWorkCreateResult {
    /// The User who created the Standing Work.
    pub user: Id,
    /// The created Standing Work identifier.
    pub work: Id,
    /// When the Standing Work is next due, or null when none is scheduled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub next_due: Option<Timestamp>,
    /// Present and true when the Space currently has all Automations paused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_paused: Option<bool>,
    /// Optional Hosted Compute billing notice for a Watcher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notice: Option<String>,
}

/// The Standing Work an update changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct StandingWorkUpdateResult {
    /// The User whose Standing Work changed.
    pub user: Id,
    /// The changed Standing Work.
    pub work: StandingWorkView,
}

/// The Standing Work a removal ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct StandingWorkRemoveResult {
    /// The User whose Standing Work was removed.
    pub user: Id,
    /// The removed Standing Work.
    pub work: Id,
    /// Always true; present so the answer states what happened.
    pub removed: bool,
}

/// What a `standing_work_run` did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum StandingWorkRunResult {
    /// The occurrence fired or was skipped.
    Fired {
        /// The User who asked.
        user: Id,
        /// The Standing Work that ran.
        work: Id,
        /// What the occurrence did.
        outcome: StandingOutcome,
    },
    /// A Watcher queued its quiet check.
    Checking {
        /// The User who asked.
        user: Id,
        /// The Standing Work that ran.
        work: Id,
        /// The quiet check Run.
        run: Id,
        /// Always `checking`.
        status: String,
    },
}

/// One Bot as `bot_list` and `bot_show` answer it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotListEntry {
    /// The projected Bot.
    #[serde(flatten)]
    pub bot: BotView,
    /// The caller's Chat with the Bot, or null when they have not opened one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub viewer_chat: Option<Id>,
    /// Whether the Bot is the caller's Primary Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub primary: Option<bool>,
}

/// The Bot, its Computer, and the caller's Chat with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotShowResult {
    /// The Bot as the caller reads it.
    pub bot: BotListEntry,
    /// Its Computer.
    pub computer: ComputerView,
    /// The caller's Chat, or null when they have not opened one.
    pub chat: Option<ChatView>,
}

/// The identity of the Chat a new Bot answers in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ChatIdentity {
    /// The Chat.
    pub id: Id,
    /// Its owner.
    pub owner: Id,
    /// Its Bot.
    pub bot: Id,
}

/// The Bot a `bot_create` made, as the create answer carries it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotCreatedView {
    /// The Bot identifier.
    pub id: Id,
    /// The User who owns it.
    pub owner: Id,
    /// Who else may use it.
    pub access: BotAccess,
    /// Whether its owner lets it manage their Bots and Groups.
    pub manage_bots: bool,
    /// Its name.
    pub name: String,
    /// A one-line description of what it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    /// The lasting instructions its owner gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub instructions: Option<String>,
    /// The folder name it locks inside its Computer's Workspace; absent for a
    /// Bot recorded before names were locked, which keeps using its own id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub workspace_dir: Option<String>,
    /// Its Computer.
    pub computer: Id,
    /// Its Chat with the owner.
    pub chat: Id,
    /// The Chat the command's creator reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub viewer_chat: Option<Id>,
    /// Whether it may write outside its Workspace fence.
    pub full_access: bool,
    /// Extra folders outside its Workspace it may write.
    pub grants: Vec<String>,
    /// Extra folders it may read. A create answer may omit the field; the
    /// projection that names the Bot supplies it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub read_grants: Option<Vec<String>>,
    /// Its thinking level.
    pub thinking: Option<ThinkingLevel>,
    /// Its Model.
    pub model: Option<Id>,
    /// The name of the Model it chose, when one was named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub model_name: Option<String>,
    /// The picture it shows.
    pub picture: BotPicture,
    /// How it answers unaddressed Group Messages.
    pub response_mode: BotResponseMode,
    /// Its Model usage.
    pub usage: BotUsage,
}

/// The Bot, Computer, and Chat a `bot_create` made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotCreateResult {
    /// The new Bot.
    pub bot: BotCreatedView,
    /// Its Computer.
    pub computer: ComputerView,
    /// Its Chat's identity.
    pub chat: ChatIdentity,
    /// The User whose command it was, when the recorded answer names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub user: Option<Id>,
}

/// The Bot a `bot_update` changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotUpdateResult {
    /// The changed Bot.
    #[serde(flatten)]
    pub bot: BotView,
    /// The User whose command it was.
    pub user: Id,
}

/// The Bot and access a `bot_sharing` recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotSharingResult {
    /// The Bot as the caller reads it.
    #[serde(flatten)]
    pub bot: BotListEntry,
    /// The User who answered.
    pub user: Id,
}

/// The Bot's move between Computers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotMoveResult {
    /// The moved Bot.
    pub bot: BotView,
    /// The Computer it left.
    pub from: ComputerView,
    /// The Computer it works on now.
    pub to: ComputerView,
}

/// The Bot a `bot_delete` removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotDeleteResult {
    /// The removed Bot.
    pub bot: Id,
    /// Always true.
    pub deleted: bool,
    /// The User whose command it was.
    pub user: Id,
    /// The standalone Boards whose scheduling the deletion repeated.
    ///
    /// A retry replays this recorded set instead of scanning every Board. The
    /// field is additive and clients may ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub boards: Option<Vec<Id>>,
}

/// The Group a `group_create` made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupCreateResult {
    /// The Group.
    pub group: Id,
    /// Whether this command created it.
    pub created: bool,
    /// The User who asked.
    pub user: Id,
    /// Whether the Group is public.
    pub public: bool,
}

/// The Group a `group_update` changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupUpdateResult {
    /// The Group.
    pub group: Id,
    /// The User who asked.
    pub user: Id,
}

/// The grant a `group_grant_set` recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupGrantSetResult {
    /// The Group.
    pub group: Id,
    /// The User who asked.
    pub user: Id,
    /// The principal the grant covers, when the answer names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub principal: Option<GroupPrincipal>,
    /// The role granted, when the answer names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub role: Option<GroupRole>,
}

/// The revoked grant a `group_grant_revoke` recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupGrantRevokeResult {
    /// The Group.
    pub group: Id,
    /// The User who asked.
    pub user: Id,
    /// The principal whose grant was revoked, when the answer names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub principal: Option<GroupPrincipal>,
}

/// The subscription a `group_bot_subscribe` changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupBotSubscribeResult {
    /// The Group.
    pub group: Id,
    /// The Bot.
    pub bot: Id,
    /// How the Bot answers new Messages.
    pub subscription: neha::record::GroupBotSubscription,
    /// The User who asked.
    pub user: Id,
}

/// A Group member change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupMemberResult {
    /// The Group.
    pub group: Id,
    /// The User whose membership changed.
    pub user: Id,
}

/// The Group a leave ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupLeaveResult {
    /// The Group.
    pub group: Id,
    /// The User who left.
    pub user: Id,
}

/// The Group a delete ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupDeleteResult {
    /// The Group.
    pub group: Id,
    /// Always true.
    pub deleted: bool,
    /// The User who asked.
    pub user: Id,
}

/// The Task a create or promote made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TaskCreateResult {
    /// The Task.
    pub task: Id,
    /// The Message that carries the Task's card.
    pub message: Id,
    /// Its state.
    pub state: TaskState,
}

/// What a `task_promote` answered: a new Task, or the one already there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum TaskPromoteResult {
    /// The Task the command created.
    Created(TaskCreateResult),
    /// The Task the Message already carries.
    Existing(crate::state::TaskView),
}

/// The Task an update changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TaskUpdateResult {
    /// The Task.
    pub task: Id,
}

/// The Task a state change ended at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TaskStateResult {
    /// The Task.
    pub task: Id,
    /// Its new state.
    pub state: TaskState,
}

/// The Board a write names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BoardResult {
    /// The Board.
    pub board: Id,
}

/// Pages and Files in one Board's Library.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BoardLibraryResult {
    /// The Pages the reader can open.
    pub pages: Vec<neha::surface::PageSummary>,
    /// The Files in this Board.
    pub files: Vec<neha::surface::FileSummary>,
    /// The caller's pins among the currently readable Pages and Files.
    #[serde(default)]
    pub pins: Vec<neha::surface::LibraryPinKey>,
    /// The cursor for the next page of regular (unpinned) Pages, when more
    /// exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_pages_cursor: Option<neha::surface::LibraryPageCursor>,
    /// The cursor for the next page of regular (unpinned) Files, when more
    /// exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_files_cursor: Option<Seq>,
}

/// The kind of Container a Bot's run token is bound to.
///
/// A one-to-one Chat is not a Container here: the Bot CLI's Board, Task, and
/// Thread pull commands refuse it so a probe cannot tell a Chat from a Chat
/// that does not exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum BotContainerKind {
    /// A Group, whose Tasks and Threads the Bot may pull.
    Group,
    /// A standalone Board, which is its own Container.
    Board,
}

/// The one Canvas a Bot pull returns, without the writer's identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotCanvas {
    /// The revision the Canvas was saved as; it starts at 1.
    pub revision: u64,
    /// The Markdown content; an empty string is a cleared Canvas.
    pub content: String,
    /// When the save was recorded.
    pub updated_at: Timestamp,
}

/// The Board or Group a Bot's run token reads with `neha board read`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotBoardReadResult {
    /// Whether the token's Container is a Group or a standalone Board.
    pub container: BotContainerKind,
    /// The Container's identifier.
    pub id: Id,
    /// Its name.
    pub name: String,
    /// A one-line description of what it is for; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    /// The User who owns it.
    pub owner: Id,
    /// Whether it is archived. A Group is never archived.
    pub archived: bool,
    /// Its Canvas, unless the caller left it out or it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub canvas: Option<BotCanvas>,
    /// The Pages and Files the acting User can read in this Container.
    pub library: BoardLibraryResult,
}

/// One Task as a Bot's pull sees it.
///
/// It carries the deterministic fields a collaborator needs to decide what to
/// pull next; the Root Message's body stays in the Thread, which
/// `neha task get` reads on demand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub struct BotTaskView {
    /// The Task.
    pub task: Id,
    /// The Group or standalone Board that owns it.
    pub group: Id,
    /// The Thread it belongs to.
    pub thread: Id,
    /// The User it belongs to.
    pub owner: Id,
    /// Its lifecycle state.
    pub state: TaskState,
    /// A named Bot, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assignee: Option<Id>,
    /// The Bot working it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub claimed_by: Option<Id>,
    /// The labels a Board matches.
    pub tags: Vec<String>,
    /// Tasks that must complete first.
    pub needs: Vec<Id>,
    /// When it was created.
    pub created: Timestamp,
}

/// The Tasks one Container holds, as a Bot's `neha task list` reads them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTaskListResult {
    /// The Tasks, newest work first bounded by the pull limit.
    pub tasks: Vec<BotTaskView>,
    /// How many Tasks the Container holds in total.
    pub total: u64,
}

/// One Task and the tail of its Thread, as `neha task get` reads them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTaskReadResult {
    /// The Task.
    pub task: BotTaskView,
    /// The Thread's newest Messages, oldest first.
    pub messages: Vec<crate::state::MessageView>,
    /// Whether the answer dropped older Messages to stay bounded.
    #[serde(default)]
    pub truncated: bool,
}

/// The tail of one Thread, as `neha thread read` reads it in a Bot's shell.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotThreadReadResult {
    /// The Thread that was read.
    pub thread: Id,
    /// Its newest Messages, oldest first.
    pub messages: Vec<crate::state::MessageView>,
    /// Whether the answer dropped older Messages to stay bounded.
    #[serde(default)]
    pub truncated: bool,
}

/// The File removed from one Board's Library.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BoardFileDeleteResult {
    /// The Board.
    pub board: Id,
    /// The removed File.
    pub file: Id,
}

/// The Canvas a save recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct GroupCanvasSaveResult {
    /// The saved Canvas.
    #[serde(flatten)]
    pub canvas: crate::state::CanvasView,
    /// The User who saved it.
    pub user: Id,
}

/// The Chat a `chat_open` returned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ChatOpenResult {
    /// The caller's Chat with the Bot.
    pub chat: ChatView,
    /// The User who asked.
    pub user: Id,
    /// Whether this command created the Chat.
    pub created: bool,
}

/// The Page a write changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PageWriteResult {
    /// The changed Page.
    #[serde(flatten)]
    pub page: PageView,
    /// The User who asked.
    pub user: Id,
}

/// The caller's pin choice for one Library item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct LibraryPinSetResult {
    /// The User who asked.
    pub user: Id,
    /// The Bot or Board whose Library holds the item.
    pub scope: Id,
    /// Whether the item is a File or a Page.
    pub item_kind: neha::surface::LibraryPinKind,
    /// The pinned File or Page.
    pub item_id: Id,
    /// Whether the item is now pinned.
    pub pinned: bool,
}

/// The Page a delete removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PageDeleteResult {
    /// The removed Page.
    pub page: Id,
    /// The User who asked.
    pub user: Id,
}

/// One action of a Run as `run_show` answers it.
///
/// A bounded answer keeps only the action's summary, so its arguments and
/// omitted byte count may be absent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RunShowAction {
    /// The action identifier.
    pub id: Id,
    /// The step that asked for it.
    pub step: u32,
    /// The tool's name.
    pub tool: String,
    /// The tool's arguments, as the record holds them. A bounded answer may
    /// shorten a large value, and its compact fallback omits the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[ts(type = "unknown")]
    pub arguments: Option<serde_json::Value>,
    /// The MCP server that owns the tool, when one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<Id>,
    /// The Computer the action ran on, when the record names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer: Option<Id>,
    /// The skill a `run_skill_script` action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub script: Option<String>,
    /// The digest of the script's bytes the action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub script_sha256: Option<String>,
    /// How it ended.
    pub status: neha::record::ActionStatus,
    /// The one-line summary the Space derived for the action, when it has
    /// one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    /// A short deterministic result cue, such as a non-zero shell exit code
    /// or a built-in count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result_hint: Option<String>,
    /// The text the Model reads; bounded answers may cut it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub output: Option<String>,
    /// Whether the output dropped bytes.
    pub truncated: bool,
    /// How many bytes the output dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub omitted_bytes: Option<u64>,
    /// The failure, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub error: Option<String>,
    /// The SHA-256 of the picture the action made, when it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub image: Option<String>,
}

/// The `run_show` answer: the projection's Run, bounded to one frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RunShowResult {
    /// The run identifier.
    pub id: Id,
    /// The Conversation it works in.
    pub chat: Id,
    /// The Bot that works it.
    pub bot: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// The command that started it.
    pub command: Id,
    /// Where the run came from.
    pub origin: RunOrigin,
    /// Whether this is a quiet Watcher check.
    pub quiet: bool,
    /// The Quoted Message that started it.
    pub message: Id,
    /// The Group Thread of that Message, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread_id: Option<Id>,
    /// The Subagent this Run works for, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subagent: Option<Id>,
    /// The title the parent Bot gave the Subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subagent_title: Option<String>,
    /// The delegated input this Run's Model reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub input: Option<String>,
    /// The last answer a Subagent Run produced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result: Option<String>,
    /// Whether a main Run has read this Subagent Run's result.
    pub delivered: bool,
    /// The cursor of the event that queued it.
    pub seq: Seq,
    /// Its status.
    pub status: RunStatus,
    /// The Bot's reply Message, when it succeeded.
    pub reply: Option<Id>,
    /// The usage the Model reported.
    pub usage: Option<Usage>,
    /// The last event that changed the Run's usage total.
    pub usage_seq: Seq,
    /// The failure, when it failed.
    pub error: Option<String>,
    /// The stable class of the failure, when it is known.
    ///
    /// It is the slug `RunFinished::error_code` recorded. A record written
    /// before the field existed carries none, unless its failure text is one
    /// of the fixed sentences an older version wrote: a cold read recognizes
    /// those and fills the class in. A successful Run carries none, and a
    /// client that reads none explains the failure text alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_code: Option<String>,
    /// The approval the Run waits on, while it is undecided.
    pub approval: Option<Id>,
    /// The Credential request the Run waits on, while it is pending.
    pub vault_request: Option<Id>,
    /// The Question the Run waits on, while it is undecided.
    pub question: Option<Id>,
    /// The directory the Run works in, when it named one.
    pub cwd: Option<String>,
    /// The write folder allowed for the next action, when one is set.
    pub once_grant: Option<String>,
    /// The steps the Run recorded, in order.
    pub steps: Vec<crate::state::StepView>,
    /// The actions the Run recorded, in order.
    pub actions: Vec<RunShowAction>,
    /// The plan the Run holds now, oldest entry first.
    pub plan: Vec<PlanEntry>,
    /// Why the Run stands aside, when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub waiting: Option<crate::state::RunWaitView>,
    /// The Run's place in its Conversation's queue; only a queued Run has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub position: Option<u32>,
    /// Whether this Run is queued at place 1 because the Bot already executes
    /// `max_concurrent_runs_per_bot` Runs in other Conversations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub busy_elsewhere: Option<bool>,
    /// Whether the answer was bounded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub truncated: Option<bool>,
}

/// The Run a stop ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RunStopResult {
    /// The Run.
    pub run: Id,
    /// Its end.
    pub status: RunStopStatus,
}

/// How a stopped Run ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunStopStatus {
    /// The Run was cancelled.
    Cancelled,
}

impl RunStopStatus {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
        }
    }
}

/// One page of Messages returned by `chat_read` and `conversation_read`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct MessagePage {
    /// Messages in chronological ascending `seq` order.
    pub messages: Vec<MessageView>,
    /// Whether additional Messages exist beyond this page in the requested direction.
    pub has_more: bool,
    /// Cursor to pass as `before_seq` to fetch the next older page (present in
    /// tail/backward mode when `has_more` is true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub older_cursor: Option<Seq>,
}

/// One Subagent as `subagent_list` answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SubagentListItem {
    /// The Subagent.
    pub subagent: Id,
    /// The title its parent gave it.
    pub title: String,
    /// Its status.
    pub status: RunStatus,
    /// How many Runs belong to it.
    pub runs: usize,
    /// Whether the caller may stop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub can_stop: Option<bool>,
}

/// The Subagents in one Conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SubagentListResult {
    /// The Subagents, newest first.
    pub subagents: Vec<SubagentListItem>,
}

/// One Subagent as `subagent_show` answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SubagentShowResult {
    /// The Subagent.
    pub subagent: Id,
    /// The title its parent gave it.
    pub title: String,
    /// Its status.
    pub status: RunStatus,
    /// The User it acts for.
    pub acting: Id,
    /// The Conversation it works in.
    pub chat: Id,
    /// The latest Run.
    pub run: Id,
    /// When that Run started, when it has.
    ///
    /// Every answer names the field, and `--json` keeps the explicit `null`
    /// the wire carries for a Run that has not started.
    #[serde(default)]
    pub started_at: Option<Timestamp>,
    /// The failure, when it failed. Only its Acting User reads it.
    pub error: Option<String>,
    /// How many steps the latest Run recorded.
    pub steps: u32,
    /// How many plan entries the latest Run holds.
    pub plan: u32,
    /// Whether the caller may stop it.
    pub can_stop: bool,
    /// The last answer it produced. Only its Acting User reads it.
    pub output: Option<String>,
}

/// What a Subagent stop ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SubagentStopResult {
    /// The Subagent.
    pub subagent: Id,
    /// Its status now.
    pub status: RunStatus,
    /// The Runs the stop ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub runs: Option<Vec<Id>>,
}

/// One Approval as `approval_list` answers it: the caller's full card, or the
/// bounded audience projection every other member reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum ApprovalCard {
    /// The caller answers this Approval.
    Full(ApprovalCardFull),
    /// Another member's Approval, projected for the reader.
    Audience(ApprovalAudienceView),
}

/// One kind of request that waits for a User.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    /// An Approval that waits for an answer.
    Approval,
    /// A Question that waits for an answer or a skip.
    Question,
    /// A credential request that waits for a saved value or a decline.
    Credential,
    /// A screen takeover request that waits for an answer.
    Takeover,
}

/// Which container holds a waiting request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum AttentionConversationKind {
    /// A private Chat.
    Chat,
    /// A Group.
    Group,
    /// A standalone Board.
    Board,
}

/// One request that waits for the caller.
///
/// Exactly one payload field matches `kind`; the others are absent. The
/// payloads are the same shapes the per-kind reads answer with, so one list
/// hydrates a client's Approval, Question, credential-request, and screen-wait
/// projections instead of joining several reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct AttentionItem {
    /// What kind of request waits.
    pub kind: AttentionKind,
    /// The Chat or Group that holds it.
    pub conversation: Id,
    /// Whether `conversation` names a Chat or a Group.
    pub conversation_kind: AttentionConversationKind,
    /// The Bot that asks.
    pub bot: Id,
    /// The Run that waits.
    pub run: Id,
    /// The request's identity: an Approval, Question, credential request, or
    /// takeover request. A takeover wait recorded before requests had an
    /// identity names its Run instead.
    pub id: Id,
    /// When the request identifier was created.
    ///
    /// Identifiers are UUID version 7, so their time prefix is the request's
    /// creation instant at millisecond precision.
    pub created_at: Timestamp,
    /// The User the request waits for.
    pub waiting_on: Id,
    /// The one-line text a reader shows for the request.
    pub summary: String,
    /// When an unattended request expires; absent for an attended one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub expires_at: Option<Timestamp>,
    /// The Approval card, when `kind` is `approval`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub approval: Option<ApprovalCard>,
    /// The Question, when `kind` is `question`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub question: Option<QuestionView>,
    /// The credential request, when `kind` is `credential`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub request: Option<VaultRequest>,
    /// The Run's wait, when `kind` is `takeover`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub wait: Option<RunWaitView>,
}

/// The answer of `attention_list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct AttentionListResult {
    /// Every request that waits for the caller, oldest first.
    pub items: Vec<AttentionItem>,
    /// The recent Board Task results the caller has not marked seen, newest
    /// first. A reader written before the field treats the answer as having
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub recent_outcomes: Option<Vec<BoardTaskOutcome>>,
    /// When the caller last marked every recent Board Task result seen, when
    /// they ever have; the watermark is persisted beside the record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub digest_seen_at: Option<Timestamp>,
    /// Local Computers whose Neha needs an update, or has one available,
    /// before the caller's work can rely on them.
    ///
    /// Only the caller's own Local Computers appear. Empty omits the field,
    /// so an older reader keeps decoding the answer unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer_updates: Option<Vec<neha::computer::ComputerUpdateNotice>>,
}

/// One File a recently finished Board Task delivered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct OutcomeFile {
    /// The File.
    pub id: Id,
    /// Its name, when the projection still holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub name: Option<String>,
}

/// One Page a recently finished Board Task delivered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct OutcomePage {
    /// The Page.
    pub id: Id,
    /// Its title, when the projection still holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub title: Option<String>,
}

/// One Board Task that recently reached a terminal state for the caller.
///
/// A finished or failed Task enters the list while the caller may still read
/// its Board or Group, whether the caller owns it or shares the Board. The
/// digest watermark drops an outcome once the caller marks the backlog seen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BoardTaskOutcome {
    /// The Board or Group that holds the Task.
    pub board: Id,
    /// The name a reader shows for that Board or Group.
    pub board_name: String,
    /// The Task.
    pub task: Id,
    /// The Task's Thread, so a Group Task opens its Group thread directly.
    pub thread: Id,
    /// The Task's title, from the Message that headed its Thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub title: Option<String>,
    /// Whether it finished or failed.
    pub state: TaskState,
    /// The last thing the Task's Bot said in its Thread, bounded for reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub result_hint: Option<String>,
    /// The Files its Thread delivered, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<OutcomeFile>,
    /// The Pages its Thread delivered, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<OutcomePage>,
    /// When its Thread last spoke, or when the Task was created.
    pub at: Timestamp,
    /// The record position that last changed the Task; the digest watermark
    /// compares against it.
    pub seq: Seq,
}

/// Where a digest summary came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum DigestSummarySource {
    /// The shared read-only assist Model wrote it.
    Model,
    /// The Space wrote the deterministic fallback.
    Fallback,
}

/// The answer of `digest_snapshot`: what the Primary Bot digest card shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct DigestSnapshotResult {
    /// How many requests wait for the caller.
    pub waiting: u32,
    /// How many recent Board Task results the caller has not marked seen.
    pub unread_outcomes: u32,
    /// `waiting` plus `unread_outcomes`: the backlog the digest names.
    pub backlog: u32,
    /// A short summary, present only when `backlog` is at least two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub summary: Option<String>,
    /// Where the summary came from, present with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub summary_source: Option<DigestSummarySource>,
    /// The backlog fingerprint: it changes when the summary describes
    /// different items, so a client refreshes one card in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub fingerprint: Option<String>,
    /// Local Computers whose Neha needs an update, or has one available,
    /// before the caller's work can rely on them.
    ///
    /// Present under the same rule as [`AttentionListResult::computer_updates`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer_updates: Option<Vec<neha::computer::ComputerUpdateNotice>>,
}

/// The answer of `digest_ack`: the watermark the Space now holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct DigestAckResult {
    /// When the caller marked the backlog seen.
    pub seen_at: Timestamp,
}

/// The starting suggestions for an empty Chat with one Bot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ChatSuggestionsResult {
    /// The three suggestions in the reader's language.
    pub suggestions: Vec<String>,
    /// Whether a Model generated the suggestions.
    ///
    /// `serde(default)` with `skip_serializing_if` makes ts-rs emit the field
    /// optional: an older or fallback answer leaves it out and reads as
    /// `false`, so the client keeps its static fallback copy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_model: bool,
    /// Whether the Bot's own starter prompts supplied the suggestions.
    ///
    /// The client accepts these even though no Model generated them; an
    /// older Space never sends the field and reads it as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_template: bool,
}

/// What an Always allow would cover, as an old Space spells it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum ApprovalScopeDisplay {
    /// The recorded scope.
    Scope(neha::record::ApprovalScope),
    /// The old sentence a pre-upgrade Space sent.
    Text(String),
}

/// Reads an explicit `null` as present, and leaves a missing field to `default`.
///
/// `Option<Option<T>>` alone reads both as `None`; this deserializer keeps the
/// Space's explicit "no lasting scope" distinct from an older answer that did
/// not name the field.
fn deserialize_present<'de, D>(
    deserializer: D,
) -> Result<Option<Option<ApprovalScopeDisplay>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<ApprovalScopeDisplay>::deserialize(deserializer).map(Some)
}

/// One Approval as `approval_list` answers it.
///
/// The caller's own Approval carries the full card; another member's carries
/// the bounded audience projection. Both expose what a card reads, and every
/// field that only an answer records stays optional.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ApprovalCardFull {
    /// The Approval.
    pub approval: Id,
    /// The Run that waits.
    pub run: Id,
    /// The Bot that asked.
    pub bot: Id,
    /// The Chat its card appears in.
    pub chat: Id,
    /// The Thread the waiting Run came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub thread: Option<Id>,
    /// The Subagent whose Run asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub subagent_title: Option<String>,
    /// The action that waits.
    pub action: Id,
    /// The step that asked.
    pub step: u32,
    /// The tool the Bot would call.
    pub tool: String,
    /// The arguments the action runs with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[ts(type = "Record<string, unknown> | null")]
    pub arguments: Option<serde_json::Value>,
    /// A short text a User reads.
    pub summary: String,
    /// Why the run asks.
    pub reason: ApprovalReason,
    /// Whether a command form defeated the rules and forced the ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub ambiguous: Option<bool>,
    /// The rule that asked, when a rule did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub rule: Option<Id>,
    /// The cautions the User reads before allowing the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub cautions: Option<Vec<neha::record::Caution>>,
    /// What an Always allow would cover.
    ///
    /// The Space writes an explicit `null` when the card can never become a
    /// lasting rule, and omits the field on answers recorded before it named
    /// one. The two are different: only the omitted field may be derived
    /// locally from the tool and its arguments.
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional = nullable)]
    #[ts(as = "Option<ApprovalScopeDisplay>")]
    pub lasting_scope: Option<Option<ApprovalScopeDisplay>>,
    /// The reader-safe copy of the scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub lasting_scope_display: Option<ApprovalScopeDisplay>,
    /// The MCP server the action's tool belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub server: Option<Id>,
    /// The directory the action works in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub cwd: Option<String>,
    /// The target path style bound to the card's scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub path_style: Option<neha::folder::PathStyle>,
    /// The Computer the action works on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub computer: Option<Id>,
    /// The User the Bot acts for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub acting: Option<Id>,
    /// The call's position among the step's calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub index: Option<u32>,
    /// The tool-call identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub call: Option<String>,
    /// Whether the card was answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub decided: Option<bool>,
    /// The Space-recorded offer deadline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub expires_at: Option<Timestamp>,
    /// Whether the card expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expired: Option<bool>,
    /// The folder a grant answer covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub grant_folder: Option<String>,
    /// The sentence Auto review gave for asking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub review_reason: Option<String>,
    /// Whether Auto review was selected but no review Model was available, so
    /// the card fell back to the User's confirmation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review_unavailable: bool,
    /// The editable outgoing draft, when this card asks to send externally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub outgoing_draft: Option<neha::record::OutgoingDraft>,
    /// The final edited draft values the User sent, when answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub decided_outgoing_draft: Option<neha::record::OutgoingDraftValues>,
    /// The cursor of `approval.requested`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seq: Option<Seq>,
}

/// The answer one Approval decision recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ApprovalDecisionResult {
    /// The Approval.
    pub approval: Id,
    /// The Run that waited.
    pub run: Id,
    /// The User who answered.
    pub user: Id,
    /// What the answer decided.
    pub status: ApprovalDecisionStatus,
    /// The rules a lasting screen answer wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rules: Option<Vec<Id>>,
    /// The lasting rule the answer wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rule: Option<Id>,
    /// The ask rule a lasting answer retired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub overridden: Option<Id>,
    /// The folder a lasting grant covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub grant: Option<String>,
    /// What an Always allow covers, when the answer records a scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope: Option<neha::record::ApprovalScope>,
    /// The folder a lasting read grant covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub read_grant: Option<String>,
}

/// What an Approval answer decided.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecisionStatus {
    /// The action may run.
    Allowed,
    /// The action was refused.
    Denied,
    /// The card expired before the answer.
    Expired,
}

/// The answer of a Question decision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct QuestionDecideResult {
    /// The Question.
    pub question: Id,
    /// The Run that asked.
    pub run: Option<Id>,
    /// The User who answered.
    pub user: Id,
    /// The answer, when the Question was answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub decision: Option<QuestionDecision>,
    /// `expired` when the card expired before the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status: Option<QuestionDecideStatus>,
}

/// The expiry status of a Question decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum QuestionDecideStatus {
    /// The card expired before the answer.
    Expired,
}

/// What one takeover answer became.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TakeoverDecision {
    /// The Run that stands aside.
    pub run: Id,
    /// The User who answered.
    pub user: Id,
    /// The request the answer names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub request: Option<Id>,
    /// What the answer became.
    pub status: TakeoverDecisionStatus,
    /// The Run's status after the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_status: Option<RunStatus>,
    /// The wait the Run has after the answer; null when it continues.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub waiting: Option<Option<crate::state::RunWaitView>>,
    /// The Message the answer wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<Id>,
    /// The text the answer wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
}

/// What a takeover answer became.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum TakeoverDecisionStatus {
    /// The User took the screen.
    TakingControl,
    /// The User declined and the Run continues.
    Declined,
    /// The request was replaced by a later one.
    StaleRequest,
    /// The request was already answered.
    AlreadyResolved,
}

/// The screen control a release ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ControlReleaseResult {
    /// The User whose control was released.
    pub user: Id,
    /// The Bot whose screen was controlled.
    pub bot: Id,
    /// The Computer.
    pub computer: Id,
    /// The screen session, when the release named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub session: Option<String>,
    /// What the release did.
    pub action: String,
    /// Whether the release resumed a Run, when the answer says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resumed: Option<bool>,
    /// The Run a withdrawal ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run: Option<Id>,
    /// The takeover request a withdrawal ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub request: Option<Id>,
    /// The Message a withdrawal wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<Id>,
    /// The text a withdrawal wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
}

/// One lasting rule as `rule_list` answers it, with the names behind its ids.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct Rule {
    /// The recorded rule.
    #[serde(flatten)]
    pub rule: RuleView,
    /// The name of the skill a `run_skill_script` rule runs, when it exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub skill_name: Option<String>,
    /// The name of the MCP server whose tool the rule matches, when it exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub server_name: Option<String>,
}

/// The rule a `rule_add` wrote.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RuleAddResult {
    /// The new rule.
    pub rule: Id,
    /// The Bot it guards.
    pub bot: Id,
    /// The User who wrote it.
    pub user: Id,
    /// What it does.
    pub effect: RuleEffect,
    /// The tool it names, when it names one.
    pub tool: Option<String>,
    /// The command prefix it matches, when it names one.
    pub command_prefix: Option<String>,
    /// The path prefix it matches, when it names one.
    pub path_prefix: Option<String>,
    /// The skill it names, when it names one.
    pub skill: Option<Id>,
    /// The skill's name, when the Space can find it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub skill_name: Option<String>,
    /// The script it names, when it names one.
    pub script: Option<String>,
    /// The MCP server it names, when it names one.
    pub server: Option<Id>,
    /// The server's name, when the Space can find it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub server_name: Option<String>,
    /// Whether the answer to a first screen use wrote this rule, when the
    /// answer replays the whole recorded rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub screen: Option<bool>,
    /// The Local Computer an app-control consent covers, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub app_computer: Option<Id>,
    /// The cursor of the recorded rule, when the answer replays it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seq: Option<Seq>,
}

/// The rule a `rule_remove` removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RuleRemoveResult {
    /// The removed rule.
    pub rule: Id,
    /// The User who removed it.
    pub user: Id,
}

/// One vendor the catalog knows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct CatalogVendor {
    /// Its catalog identifier.
    pub id: String,
    /// The name the catalog shows.
    pub name: String,
    /// The npm package that speaks its protocol.
    pub npm: String,
    /// The protocol the Space speaks to it, when it can speak one.
    pub protocol: Option<ProviderProtocol>,
    /// Whether the catalog names enough to connect it without overrides.
    pub selectable: bool,
    /// The base address the catalog names.
    pub api: Option<String>,
    /// The environment variables that hold its key.
    pub env: Vec<String>,
    /// The documentation address it names.
    pub doc: Option<String>,
    /// How many Models it offers.
    pub model_count: usize,
}

/// One Model an unsaved connection would offer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PreviewModel {
    /// The name the Provider expects.
    pub name: String,
    /// The context window in tokens.
    pub context_limit: u32,
    /// The largest output in tokens.
    pub max_output: u32,
    /// Whether it reads images.
    pub reads_images: bool,
    /// Whether it can think.
    pub thinks: bool,
    /// Whether it can call tools.
    pub tools: bool,
    /// The value each thinking level sends, when one is known.
    pub thinking: Option<Thinking>,
    /// The accepted thinking levels for older readers.
    pub thinking_levels: Vec<ThinkingLevel>,
    /// Where the metadata came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub source: Option<ModelSource>,
    /// Whether a capability used the conservative fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub metadata_unavailable: Option<bool>,
    /// Where each field came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub field_sources: Option<neha::surface::ModelFieldSources>,
    /// The fields the connection states instead of inheriting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub overrides: Option<ModelOverrides>,
    /// The metadata's display name, when it differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub display_name: Option<String>,
    /// The metadata's lifecycle status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub status: Option<String>,
    /// The metadata's release date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub release_date: Option<String>,
    /// Resolved per-million-token pricing in micro-USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub pricing: Option<neha::usage::ModelPricing>,
}

/// One recorded Model as a Provider command answers it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RecordedModel {
    /// The Model identifier.
    pub id: Id,
    /// The name the Provider expects.
    pub name: String,
    /// The context window in tokens.
    pub context_limit: u32,
    /// The largest output in tokens.
    pub max_output: u32,
    /// Whether it reads images.
    pub reads_images: bool,
    /// Whether it can think.
    pub thinks: bool,
    /// Whether it can call tools.
    pub tools: bool,
    /// The value each thinking level sends, when one is known.
    pub thinking: Option<Thinking>,
    /// The accepted thinking levels for older readers.
    pub thinking_levels: Vec<ThinkingLevel>,
    /// Where the metadata came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub source: Option<ModelSource>,
    /// The fields an Admin stated instead of inheriting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub overrides: Option<ModelOverrides>,
    /// The metadata's display name, when it differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub display_name: Option<String>,
    /// The metadata's lifecycle status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub status: Option<String>,
    /// The metadata's release date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub release_date: Option<String>,
    /// Whether a capability used the conservative fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub metadata_unavailable: Option<bool>,
    /// Where each field came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub field_sources: Option<neha::surface::ModelFieldSources>,
    /// Resolved per-million-token pricing in micro-USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub pricing: Option<neha::usage::ModelPricing>,
}

/// The Models an unsaved catalog connection would offer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct CatalogPreview {
    /// The vendor the preview names.
    pub vendor: String,
    /// The protocol the Space would speak.
    pub protocol: ProviderProtocol,
    /// The base address the catalog names.
    pub base_url: Option<String>,
    /// The Models the connection would offer.
    pub models: Vec<PreviewModel>,
    /// The default Model it would name.
    pub default_model: Option<String>,
}

/// One deduplicated catalog Model spec returned by `catalog_search`.
///
/// Carries only capabilities and token limits—never third-party pricing—so a
/// User can fill in an alias or custom Model's specs without copying another
/// vendor's rates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct CatalogModelMatch {
    /// Representative Model identifier (unprefixed when available).
    pub id: String,
    /// Human-readable display label, when it differs from `id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub display_name: Option<String>,
    /// Representative catalog vendor id.
    pub vendor: String,
    /// Resolved context window in tokens, when stated by the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub context_limit: Option<u32>,
    /// Resolved maximum output in tokens, when stated by the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub max_output: Option<u32>,
    /// Whether the Model reads images.
    pub reads_images: bool,
    /// Whether the Model supports tool calls.
    pub tools: bool,
    /// Resolved thinking levels for the requested protocol, when supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub thinking: Option<Thinking>,
}

/// The answer of `provider_preview`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderPreviewResult {
    /// The catalog vendor id, when a vendor preset was previewed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub vendor: Option<String>,
    /// The protocol the Space would speak.
    pub protocol: ProviderProtocol,
    /// The base address it would call.
    pub base_url: String,
    /// The catalog vendor whose metadata its Models inherit.
    pub metadata_vendor: Option<String>,
    /// How it would learn its Models.
    pub discovery_mode: ProviderDiscoveryMode,
    /// The Models the connection would offer.
    pub models: Vec<PreviewModel>,
    /// The default Model it would name.
    pub default_model: Option<String>,
    /// A `/v1` sibling address that answered when the entered base returned 404.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_base_url: Option<String>,
}

/// The result of one Provider probe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderTestResult {
    /// Whether the probe reached a usable listing.
    pub ok: bool,
    /// What the probe found.
    pub status: ProviderTestStatus,
    /// The HTTP status, when one arrived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub http_status: Option<u16>,
    /// How long the probe took.
    pub latency_ms: u64,
    /// How many Models the endpoint listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_count: Option<usize>,
    /// The Model names the endpoint listed, when it named some.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub models: Option<Vec<String>>,
    /// Whether the Model the probe asked for was listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_found: Option<bool>,
    /// The `/v1` sibling address the probe suggests adopting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_base_url: Option<String>,
    /// What the probe says in the User's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<String>,
}

/// What one Provider probe found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum ProviderTestStatus {
    /// The listing was usable.
    Ok,
    /// The key was refused.
    AuthFailed,
    /// The base address has no `/v1` sibling the endpoint answers at.
    MissingV1,
    /// The endpoint holds no listing.
    NotFound,
    /// The request did not finish.
    Unreachable,
    /// The endpoint failed.
    ServerError,
    /// The endpoint answers something other than a Model listing.
    UnsupportedListing,
}

impl ProviderTestStatus {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::AuthFailed => "auth_failed",
            Self::MissingV1 => "missing_v1",
            Self::NotFound => "not_found",
            Self::Unreachable => "unreachable",
            Self::ServerError => "server_error",
            Self::UnsupportedListing => "unsupported_listing",
        }
    }
}

/// The Provider a write recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderWriteResult {
    /// The Provider.
    pub provider: Id,
    /// The protocol it speaks.
    pub protocol: ProviderProtocol,
    /// The base address it calls.
    pub base_url: String,
    /// The Models it offers.
    pub models: Vec<RecordedModel>,
    /// The default Model it names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub default_model: Option<String>,
    /// Who owns and pays for it.
    pub scope: ProviderScope,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
    /// The friendly name it was given, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
}

/// The Provider a key or removal command names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderKeyResult {
    /// The Provider.
    pub provider: Id,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
}

/// The Provider and Models a refresh recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderRefreshResult {
    /// The Provider.
    pub provider: Id,
    /// Its Models now.
    pub models: Vec<RecordedModel>,
    /// Its default Model now.
    pub default_model: Option<Id>,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
    /// Where the refreshed data came from.
    ///
    /// A refresh recorded before the source was part of the answer replays
    /// without it; absent means the source is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refreshed_from: Option<String>,
}

/// The Provider fields an edit changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderEditResult {
    /// The Provider.
    pub provider: Id,
    /// Its friendly name, when the edit named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// Whether it is paused, when the edit named that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled: Option<bool>,
    /// Its base address, when the edit named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_url: Option<String>,
    /// Its protocol, when the edit named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub protocol: Option<ProviderProtocol>,
    /// Its metadata vendor, when the edit named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub metadata_vendor: Option<String>,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
    /// Its Models, when the edit changed them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub models: Option<Vec<RecordedModel>>,
    /// Its default Model, when the edit changed the Model list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub default_model: Option<Option<Id>>,
    /// Who owns and pays for it.
    pub scope: ProviderScope,
}

/// The Models a Model command changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ProviderModelsUpdatedResult {
    /// The Provider.
    pub provider: Id,
    /// Its Models now.
    pub models: Vec<RecordedModel>,
    /// Its default Model now.
    pub default_model: Option<Id>,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
}

/// The Models a bulk enable or pause changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ModelSetEnabledResult {
    /// The Provider.
    pub provider: Id,
    /// Its Models now.
    pub models: Vec<RecordedModel>,
    /// Its default Model now.
    pub default_model: Option<Id>,
    /// The User who owns a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner: Option<Id>,
    /// The state the command set.
    pub enabled: bool,
    /// How many Models changed.
    pub updated: u64,
    /// The default Models the command kept enabled.
    pub skipped_default: Vec<Id>,
}

/// What a `model_default` changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum ModelDefaultResult {
    /// A Space Provider's Model became the default.
    Space {
        /// The Provider.
        provider: Id,
        /// Its Models now.
        models: Vec<RecordedModel>,
        /// The default Model.
        default_model: Id,
    },
    /// A Deployment Model became the default.
    Deployment {
        /// The Provider.
        provider: Id,
        /// The default Model.
        default_model: Id,
        /// Who owns and pays for it.
        scope: ProviderScope,
    },
}

/// What a Space's Hosted Computers can serve.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerCapability {
    /// Whether this Space runs worker-backed Desktops.
    pub desktops: bool,
    /// How many Desktops the caller may create.
    pub limit: u32,
    /// How many the caller has.
    pub used: u32,
    /// How many Desktops the Space may create.
    pub space_limit: u32,
    /// How many the Space has.
    pub space_used: u32,
    /// The deployment's maximum per-User Desktop quota, when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_desktops_per_user: Option<u32>,
    /// The deployment's maximum per-Space Desktop quota, when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_desktops_per_space: Option<u32>,
    /// Whether Desktops stay awake.
    pub always_on: bool,
    /// Whether Compute applies to this Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compute_supported: Option<bool>,
    /// The effective Hosted Compute rate in micro-USD per hour; `0` is Free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compute_rate_micro_usd_per_hour: Option<u64>,
    /// Whether the Operator paused Hosted Computers deployment-wide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compute_paused: Option<bool>,
}

/// What a `computer_permission_request` opened on a Local Computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerPermissionRequestResult {
    /// The readable outcome the Local Computer returned.
    pub message: String,
}

/// What one `computer_mcp_config_get` or `computer_mcp_config_set` answered.
///
/// The Computer's local server table travels only in this owner-only answer:
/// the Space never records it, and a non-owner is refused the command itself.
/// `error` carries the daemon's readable refusal (for example an unusable
/// configuration file or a validation failure) while `servers` keeps the
/// configuration the machine currently serves, so Settings can show the
/// reason beside the existing server list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerMcpConfigResult {
    /// The servers the Computer currently serves; empty when none is
    /// configured or when the configuration could not be read.
    pub servers: Vec<neha::computer::ComputerMcpServerConfig>,
    /// Why the Computer refused to read or save its configuration; absent on
    /// success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// The Desktop a reset cleared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerResetResult {
    /// The Desktop.
    pub computer: Id,
    /// The Bots that stayed on it.
    pub bots: Vec<Id>,
    /// Its kind; always `hosted`.
    pub kind: String,
    /// The User who asked.
    pub user: Id,
}

/// A Machine command's answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerMachineResult {
    /// The Computer as the caller reads it.
    pub computer: ComputerView,
}

/// One managed Computer in the Operator's inventory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerAdminRow {
    /// The Computer.
    pub id: Id,
    /// Its owner.
    pub owner: Id,
    /// Its owner's display name.
    pub owner_name: String,
    /// Its name.
    pub name: String,
    /// Whether it is the Space Computer.
    pub space: bool,
    /// Whether its channel is up.
    pub online: bool,
    /// Whether it has a screen backend.
    pub screen: bool,
    /// Whether a worker-backed Desktop is asleep.
    pub asleep: bool,
    /// Whether a worker-backed Desktop is starting.
    pub starting: bool,
    /// Whether the most recent Worker start attempt for this Hosted Computer
    /// failed; cleared when a new start begins or the Worker comes online.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub start_failed: Option<bool>,
    /// The Bots that work on it.
    pub bots: Vec<ComputerAdminBot>,
}

/// One Bot row of a managed Computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerAdminBot {
    /// The Bot.
    pub id: Id,
    /// Its name.
    pub name: String,
}

/// The managed Computers an Admin may stop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerAdminInventory {
    /// The Computers.
    pub computers: Vec<ComputerAdminRow>,
}

/// The Computer a delete removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerDeleteResult {
    /// The removed Computer.
    pub computer: Id,
    /// Its owner.
    pub owner: Id,
}

/// One Computer Grant and the Computer it now covers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerGrantResult {
    /// The Computer as its owner reads it, with its Bot roster.
    pub computer: ComputerView,
    /// The Bot the grant names.
    pub bot: Id,
    /// The Computer's owner, which a replayed command reads.
    pub owner: Id,
}

/// One skill a library holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct Skill {
    /// The Skill identifier.
    pub id: Id,
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: String,
    /// The body of its `SKILL.md`.
    pub body: String,
    /// The scripts it carries.
    pub scripts: Vec<neha::record::SkillScript>,
    /// The reference documents it carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub references: Option<Vec<neha::record::SkillFile>>,
    /// The assets it carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assets: Option<Vec<neha::record::SkillFile>>,
    /// The library that holds it.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    #[serde(default)]
    pub bot: Option<Id>,
    /// The package that brought it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub plugin: Option<Id>,
}

/// One script of one Skill, with its content when it is readable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillDetailScript {
    /// The script's file name.
    pub name: String,
    /// The digest of its bytes.
    pub sha256: String,
    /// Its text, when the answer carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub content: Option<String>,
}

/// The authorized contents of one Skill.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillDetail {
    /// The Skill.
    pub skill: Id,
    /// The library that holds it.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    pub bot: Option<Id>,
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: String,
    /// The body of its `SKILL.md`.
    pub body: String,
    /// The scripts it carries.
    pub scripts: Vec<SkillDetailScript>,
    /// The reference documents it carries.
    pub references: Vec<neha::record::SkillFile>,
    /// The assets it carries.
    pub assets: Vec<neha::record::SkillFile>,
    /// The User who added it.
    pub by: Id,
    /// The package that brought it, when one did.
    pub plugin: Option<Id>,
    /// Whether the answer dropped script content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub truncated: Option<bool>,
}

/// The write answer of one Skill change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillUpdateSummary {
    /// The Skill.
    pub skill: Id,
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: String,
    /// The names of its scripts.
    pub scripts: Vec<String>,
    /// The User who changed it.
    pub user: Id,
}

/// The Skill a `skill_add` created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillAddResult {
    /// The Skill.
    pub skill: Id,
    /// The library that holds it.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    pub bot: Option<Id>,
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: String,
    /// The names of its scripts.
    pub scripts: Vec<String>,
}

/// The Skill a removal ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillRemoveResult {
    /// The Skill.
    pub skill: Id,
    /// Its name.
    pub name: String,
}

/// The Skill a Bot enabled or disabled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotSkillResult {
    /// The Bot.
    pub bot: Id,
    /// The Skill.
    pub skill: Id,
    /// The Skill's name.
    pub name: String,
    /// Whether the Bot has it enabled now.
    pub enabled: bool,
}

/// One MCP server as `mcp_list` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpServer {
    /// The server.
    pub server: Id,
    /// Its name.
    pub name: String,
    /// How the Space reaches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transport: Option<neha::record::McpTransport>,
    /// Where an HTTP server answers.
    pub url: Option<String>,
    /// The executable a stdio server launches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub command: Option<String>,
    /// A stdio server's arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub args: Option<Vec<String>>,
    /// A stdio server's environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub env: Option<std::collections::BTreeMap<String, String>>,
    /// A stdio server's working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub cwd: Option<String>,
    /// Whether the working directory hangs from the package's data directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub data_cwd: Option<bool>,
    /// The scope the server belongs to.
    pub scope: neha::record::McpScope,
    /// The User who owns it, when its scope is one User's.
    pub user: Option<Id>,
    /// The account that connected it.
    pub by: Id,
    /// That account's display name.
    pub by_name: String,
    /// The package that brought it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub plugin: Option<Id>,
    /// Whether a call by the reader would connect.
    pub connected: bool,
    /// What a call by the reader would find for a credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub credential: Option<McpCredentialKind>,
    /// Why a call by the reader would not connect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<McpConnectionReason>,
    /// The OAuth client this server would sign in with, when one is
    /// configured for it; the secret is never part of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oauth_client: Option<McpOAuthClientView>,
}

/// What a call by one reader would find for an MCP credential.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "kebab-case")]
pub enum McpCredentialKind {
    /// Nothing is stored.
    None,
    /// Only the Space's credential.
    Space,
    /// Only the reader's own credential.
    User,
    /// Both the Space's and the reader's.
    SpaceAndUser,
}

/// Why a call by one reader would not reach an MCP server.
///
/// The Space reduces HTTP failures to these codes, but a broken stdio package
/// can carry its own explanation sentence on the wire. The typed client keeps
/// the closed set by reading an explanation as [`Self::Failed`]; browser
/// selectors must still guard against the raw sentence an older or mismatched
/// Space can send at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpConnectionReason {
    /// The server needs a credential.
    AuthRequired,
    /// The server did not answer.
    Unreachable,
    /// The server, or its launch, failed.
    Failed,
}

impl<'de> Deserialize<'de> for McpConnectionReason {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(match text.as_str() {
            "auth_required" => Self::AuthRequired,
            "unreachable" => Self::Unreachable,
            _ => Self::Failed,
        })
    }
}

/// One tool an MCP server declares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpTool {
    /// The tool's name.
    pub name: String,
    /// What it does.
    pub description: Option<String>,
}

/// The tools one MCP server declares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpToolsResult {
    /// The server.
    pub server: Id,
    /// Whether a call by the reader would connect.
    pub connected: bool,
    /// The tools it declares.
    pub tools: Vec<McpTool>,
    /// Why a call would not connect, when it would not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    /// Whether the answer dropped tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub truncated: Option<bool>,
}

/// What became of one MCP browser sign-in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpSignInStatusResult {
    /// The sign-in.
    pub sign_in: Id,
    /// Its state.
    pub state: McpSignInState,
    /// The server it finishes at, when it names one.
    pub server: Option<Id>,
    /// Whether a call by this account would reach the server now.
    pub connected: bool,
    /// Why it failed, when it did.
    pub reason: Option<String>,
}

/// The state of one MCP browser sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpSignInState {
    /// The flow waits for the browser.
    Pending,
    /// The credential was stored.
    Finished,
    /// The flow failed or expired.
    Failed,
}

/// The sign-in a `mcp_sign_in_start` opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpSignInStartResult {
    /// The sign-in.
    pub sign_in: Id,
    /// The address the User signs in at.
    pub url: String,
}

/// The answer of one MCP Connect Tool call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum McpAppCallResult {
    /// The server answered.
    Ok {
        /// Always `ok`.
        status: McpAppOkStatus,
        /// The server's answer, after redaction.
        #[ts(type = "unknown")]
        result: serde_json::Value,
    },
    /// The tool is destructive, so the reader must confirm it first.
    ConfirmationRequired {
        /// Always `confirmation_required`.
        status: McpAppConfirmationStatus,
        /// The tool.
        tool: String,
        /// What the tool does.
        description: String,
    },
    /// The server needs a sign-in first.
    AuthRequired {
        /// Always `auth_required`.
        status: McpAppAuthStatus,
        /// The server.
        server: Id,
    },
}

/// One `ui://` resource's text content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpResourceContent {
    /// The resource's address.
    pub uri: String,
    /// Its media type, when the server named one.
    #[serde(rename = "mimeType", default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mime_type: Option<String>,
    /// Its text.
    pub text: String,
}

/// The `ok` status of an MCP app answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpAppOkStatus {
    /// The call or read succeeded.
    Ok,
}

/// The status of an MCP app answer that needs confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpAppConfirmationStatus {
    /// The tool must be confirmed before it runs.
    ConfirmationRequired,
}

/// The status of an MCP app answer that needs a sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpAppAuthStatus {
    /// The server needs a sign-in.
    AuthRequired,
}

/// The contents one `mcp_app_resource` read returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpAppResourceContents {
    /// The contents the server returned.
    pub contents: Vec<McpResourceContent>,
}

/// The answer of one MCP App resource read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum McpAppResourceResult {
    /// The resource's text.
    Ok {
        /// Always `ok`.
        status: McpAppOkStatus,
        /// The resource contents.
        result: McpAppResourceContents,
    },
    /// The server needs a sign-in first.
    AuthRequired {
        /// Always `auth_required`.
        status: McpAppAuthStatus,
        /// The server.
        server: Id,
    },
}

/// The server a `mcp_add` registered, or the probe it ran.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum McpAddResult {
    /// A server was registered or connected.
    Server {
        /// The server.
        server: Id,
        /// Its name.
        name: String,
        /// Its address; null for a historical stdio server.
        #[serde(default)]
        url: Option<String>,
        /// Its scope.
        scope: neha::record::McpScope,
        /// The User whose credential it holds, when it holds one.
        user: Option<Id>,
        /// The account that connected it.
        by: Id,
        /// Whether a call by the account would connect.
        connected: bool,
        /// Why a call would not connect.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reason: Option<String>,
        /// Whether the server advertises an OAuth sign-in, when discovery
        /// could tell; absent leaves the ordinary connect hint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        oauth: Option<bool>,
    },
    /// A read-only probe answered whether the address connects.
    Probe {
        /// Whether the address connects.
        connected: bool,
        /// Why it does not.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reason: Option<String>,
        /// Whether the address advertises an OAuth sign-in, when discovery
        /// could tell; absent leaves the ordinary connect hint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        oauth: Option<bool>,
    },
}

/// The server an `mcp_connect` attached a credential to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpConnectResult {
    /// The server.
    pub server: Id,
    /// Whether a call by the account would connect.
    pub connected: bool,
    /// The User whose credential it is.
    pub user: Id,
    /// The server's name, when the answer names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// The server's address, when the answer names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    /// The server's scope, when the answer names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope: Option<neha::record::McpScope>,
    /// The account that connected it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub by: Option<Id>,
    /// What the attached credential is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub credential: Option<String>,
}

/// The server an `mcp_remove` removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpRemoveResult {
    /// The server.
    pub server: Id,
    /// Its name.
    pub name: String,
    /// The User whose command it was.
    pub user: Id,
}

/// The server a Bot enabled or disabled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotMcpResult {
    /// The Bot.
    pub bot: Id,
    /// The server.
    pub server: Id,
    /// The server's name.
    pub name: String,
}

/// One package an Admin installed, and what it brought.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct InstalledPackage {
    /// The package.
    pub plugin: Id,
    /// Its name.
    pub name: String,
    /// Its version, when it names one.
    pub version: Option<String>,
    /// The commit it was fetched at, when it came from a repository.
    pub commit: Option<String>,
    /// The digest of its installed content.
    pub digest: String,
    /// The source its installation record names.
    pub source: String,
    /// The exact index, repository, or directory identity its record names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub source_identity: Option<String>,
    /// Whether the Space offers it.
    pub enabled: bool,
    /// What one server row of the package says.
    pub servers: Vec<InstalledPackageServer>,
    /// The skills it brought.
    pub skills: Vec<InstalledPackageSkill>,
    /// The package's icon as a data URL, when its stored archive declares a
    /// readable one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub icon: Option<String>,
}

/// One server a package brought.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct InstalledPackageServer {
    /// The server.
    pub server: Id,
    /// Its name.
    pub name: String,
    /// How the Space reaches it, when the row names its components.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transport: Option<neha::record::McpTransport>,
    /// Its address, for an HTTP server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    /// The executable it launches, for a stdio server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub command: Option<String>,
}

/// One skill a package brought.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct InstalledPackageSkill {
    /// The Skill.
    pub skill: Id,
    /// Its name.
    pub name: String,
}

/// One server an install registered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PluginInstallServer {
    /// The server.
    pub server: Id,
    /// Its name.
    pub name: String,
    /// Its address, for an HTTP server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    /// The executable it launches, for a stdio server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
    /// How the Space reaches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transport: Option<neha::record::McpTransport>,
}

/// One skill an install added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PluginInstallSkill {
    /// The Skill.
    pub skill: Id,
    /// Its name.
    pub name: String,
}

/// The answer of one package install.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PluginInstallResult {
    /// The package.
    pub plugin: Id,
    /// Its name.
    pub name: String,
    /// Its version, when it names one.
    pub version: Option<String>,
    /// The digest of its installed content.
    pub digest: String,
    /// The commit it was fetched at.
    pub commit: Option<String>,
    /// The source it came from.
    pub source: String,
    /// The servers it registered.
    pub servers: Vec<PluginInstallServer>,
    /// The skills it added.
    pub skills: Vec<PluginInstallSkill>,
    /// The components the Space skipped and why.
    pub skipped: Vec<String>,
    /// The cleanup an older Space still owed, when it reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cleanup: Option<String>,
    /// The User whose command it was.
    pub user: Id,
}

/// The package a removal ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PluginRemoveResult {
    /// The package.
    pub plugin: Id,
    /// Its name.
    pub name: String,
    /// The cleanup an older Space still owed, when it reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cleanup: Option<String>,
    /// The User whose command it was.
    pub user: Id,
}

/// The package an enable or pause changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PluginEnabledResult {
    /// The package.
    pub plugin: Id,
    /// Whether the Space offers it now.
    pub enabled: bool,
    /// The User whose command it was.
    pub user: Id,
}

/// One delivery of a Vault entry to a Bot's action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct VaultUse {
    /// When the delivery happened.
    pub at: Timestamp,
    /// The Bot that received the entry.
    pub bot: Id,
    /// The Bot's name now, or null once it no longer exists.
    pub bot_name: Option<String>,
}

/// One Vault entry as a listing names it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct VaultEntry {
    /// The entry.
    pub entry: Id,
    /// Its kind.
    pub kind: VaultKind,
    /// The name a tool names.
    pub name: String,
    /// The text the User reads for it.
    pub label: String,
    /// When a Bot should use it.
    pub hint: String,
    /// Which Bots may use it.
    pub bots: VaultBots,
    /// The built-in shape the entry takes; absent for a single value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub template: Option<VaultTemplate>,
    /// The fields a custom entry declares; absent for a built-in template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub schema: Option<VaultSchema>,
    /// The non-secret values the entry holds.
    #[serde(default)]
    #[ts(type = "Record<string, unknown>")]
    pub values: BTreeMap<String, serde_json::Value>,
    /// The environment variables the entry's secrets reach an action under.
    #[serde(default)]
    pub variables: Vec<VaultVariable>,
    /// The Run a one-off entry belongs to; absent for a persistent entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub ephemeral_run: Option<Id>,
    /// Whether the sealed value opens.
    pub readable: bool,
    /// The last delivery to a Bot, or null when no Bot has used it.
    pub last_used: Option<VaultUse>,
    /// The User whose Vault holds it.
    pub owner: Id,
}

/// One credential request a Bot waits on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct VaultRequest {
    /// The request.
    pub request: Id,
    /// The Run that waits.
    pub run: Id,
    /// The Chat its Card appears in.
    pub chat: Id,
    /// The Bot that asks.
    pub bot: Id,
    /// The kind of entry it asks for.
    pub kind: VaultKind,
    /// The name the entry takes.
    pub name: String,
    /// The text the Card reads.
    pub label: String,
    /// Why the Bot asks.
    pub purpose: String,
    /// The entry the saved value replaces, when the name is taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub replace: Option<Id>,
    /// The built-in shape the request starts from; absent for a single value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub template: Option<VaultTemplate>,
    /// The fields a custom request declares; absent for a built-in template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub schema: Option<VaultSchema>,
    /// The non-secret values the card starts with; absent for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    #[ts(type = "Record<string, unknown> | null")]
    pub defaults: Option<BTreeMap<String, serde_json::Value>>,
    /// The entry the User granted instead of saving a new value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub granted_entry: Option<Id>,
    /// Whether the User saved the entry.
    pub saved: bool,
    /// Whether the User declined it.
    pub declined: bool,
    /// Whether the request expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expired: Option<bool>,
    /// When it expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub expires_at: Option<Timestamp>,
    /// Whether this request collects a one-off answer that cannot be saved to
    /// the Vault or reuse an existing entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ephemeral_only: Option<bool>,
    /// The cursor of the request or outcome event the page last applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seq: Option<Seq>,
}

/// The answer of `vault_list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct VaultList {
    /// The caller's entries.
    pub entries: Vec<VaultEntry>,
    /// The credential requests the read named.
    pub requests: Vec<VaultRequest>,
}

/// The entry a Vault write changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct VaultEntryResult {
    /// The entry.
    pub entry: Id,
    /// The User whose Vault holds it.
    pub user: Id,
}

/// The answer of one successful Vault submit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum VaultSubmitResult {
    /// The value was saved.
    Saved {
        /// The request.
        request: Id,
        /// The entry it saved.
        entry: Id,
        /// The Run that waited.
        run: Id,
        /// The User who saved it.
        user: Id,
        /// Whether the answer reused an entry the User already held.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        granted: bool,
        /// Whether the saved entry lives only for the request's Run.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ephemeral: bool,
        /// The expiry marker, absent when the value was saved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        status: Option<VaultExpiredStatus>,
    },
    /// The request expired before the value arrived.
    Expired {
        /// The request.
        request: Id,
        /// The Run that waited.
        run: Id,
        /// The User whose command it was.
        user: Id,
        /// Always `expired`.
        status: VaultExpiredStatus,
    },
}

/// The answer of one Vault decline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum VaultDeclineResult {
    /// The request expired before the answer.
    ///
    /// This variant comes first because Serde's untagged decoding takes the
    /// first shape that fits: the expired answer and the declined answer share
    /// every field, and only the required `status` tells them apart. A
    /// declined answer omits it, so it can never fit this narrower shape.
    Expired {
        /// The request.
        request: Id,
        /// The Run that waited.
        run: Id,
        /// The User whose command it was.
        user: Id,
        /// Always `expired`.
        status: VaultExpiredStatus,
    },
    /// The request was declined.
    Declined {
        /// The request.
        request: Id,
        /// The Run that waited.
        run: Id,
        /// The User who declined it.
        user: Id,
        /// The expiry marker, absent when the request was declined.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        status: Option<VaultExpiredStatus>,
    },
}

/// The expiry marker of a Vault answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum VaultExpiredStatus {
    /// The request expired.
    Expired,
}

/// One memory entry as a listing names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct MemoryEntry {
    /// The entry.
    pub memory: Id,
    /// Its kind.
    pub kind: MemoryKind,
    /// Where it applies.
    pub scope: MemoryScope,
    /// The Chat or Group it applies in; null for an owner entry.
    pub scope_id: Option<Id>,
    /// The entry's author.
    pub author: Id,
    /// Whether the author is the Bot.
    pub author_bot: bool,
    /// The Message, run, or command that wrote it.
    pub source: Id,
    /// What kind of thing wrote it.
    pub source_kind: MemorySourceKind,
    /// The entry's text in UTF-8 bytes.
    pub size: usize,
    /// Whether the User reads the entry's text.
    pub readable: bool,
    /// Whether the User may remove the entry.
    pub removable: bool,
    /// The entry's text, present only when the User reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
}

/// The answer of `memory_list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct MemoryListResult {
    /// One Bot's memory.
    pub entries: Vec<MemoryEntry>,
    /// How many bytes each kind holds.
    pub used: std::collections::HashMap<MemoryKind, usize>,
    /// How many bytes each kind may hold.
    pub limits: std::collections::HashMap<MemoryKind, usize>,
}

/// The entry a memory save recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct MemorySaveResult {
    /// The entry.
    pub memory: Id,
    /// Its kind.
    pub kind: MemoryKind,
    /// Where it applies.
    pub scope: MemoryScope,
    /// The Chat or Group it applies in; null for an owner entry.
    pub scope_id: Option<Id>,
    /// The entries it replaced.
    pub replaced: Vec<Id>,
    /// How many bytes each kind has left.
    pub remaining: std::collections::HashMap<MemoryKind, usize>,
    /// The User whose command it was.
    pub user: Id,
}

/// The entry a memory removal ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct MemoryRemoveResult {
    /// The entry.
    pub memory: Id,
    /// The User whose command it was.
    pub user: Id,
}

/// The Space settings a client may see.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceSettings {
    /// Whether a Bot answers a new Space's first Message.
    pub welcome_bot: bool,
    /// Whether Standing Work is paused.
    pub standing_work_paused: bool,
    /// Whether Members may connect Personal Providers.
    pub allow_personal_providers: bool,
    /// The thinking level a Bot runs at when it follows the Space default.
    pub default_thinking: Option<ThinkingLevel>,
    /// The thinking level the Space records as its preference.
    pub default_thinking_preference: Option<ThinkingLevel>,
    /// Whether this Space runs on a Control Plane.
    pub hosted: bool,
    /// The address of the Space directory, when there is one.
    pub your_spaces_url: Option<String>,
    /// The directory's name for this Space.
    pub space_name: Option<String>,
    /// The deployment's Space identifier, when the client already knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub space_id: Option<String>,
    /// Whether this is a Local Space with at most one Member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub solo_local: Option<bool>,
}

/// What a Space reports about itself and the Computers it supports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceInfoResult {
    /// The Space's name in the directory, when it has one.
    pub name: Option<String>,
    /// The authoritative origin a Computer pairs through, with no trailing slash.
    pub origin: String,
    /// Which kinds of Computer this Space supports.
    pub computers: SpaceInfoComputers,
    /// The deployment topology this Space runs under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub deployment_mode: Option<DeploymentMode>,
    /// Whether this is a Local Space with at most one member, run for one person.
    ///
    /// `serde(default)` with `skip_serializing_if` makes ts-rs emit the field
    /// optional, so a reader treats an older server's absence as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub solo_local: bool,
}

/// The Computer kinds one Space supports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceInfoComputers {
    /// Whether this Space can create Hosted Computers right now.
    pub hosted: bool,
    /// Whether a Local Computer can pair; pairing is always available.
    pub local: bool,
    /// Where SSH Computers stand under this deployment's policy.
    pub ssh: SpaceInfoSsh,
}

/// Whether an SSH Computer may connect and why it may not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceInfoSsh {
    /// Whether this deployment can dial an SSH host.
    pub available: bool,
    /// Whether only public hosts are reachable.
    pub public_hosts_only: bool,
    /// Why an SSH dial is refused, when a deployment policy refuses it.
    pub refusal_reason: Option<String>,
}

/// The caller's evaluated feature flags and visible experimental features.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct FeatureFlagsResult {
    /// Monotonic revision of the deployment flag ruleset (`0` for static seeds).
    pub revision: u64,
    /// Resolved boolean values for active `Wip` flags plus all `Ops` and `Labs`
    /// flags. Disabled `Wip` keys are intentionally omitted.
    #[serde(default)]
    pub flags: BTreeMap<String, bool>,
    /// Experimental (`Labs`) features exposed to Settings and CLI.
    #[serde(default)]
    pub labs: Vec<LabFlagView>,
    /// Detailed evaluation rows for every key present in `flags`, used by CLI
    /// inspection (`neha feature list --all`). Disabled `Wip` flags are omitted.
    #[serde(default)]
    pub details: Vec<FeatureFlagDetailView>,
}

/// One experimental (`Labs`) feature as Settings and CLI display it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct LabFlagView {
    /// Canonical flag key.
    pub key: String,
    /// Whether the toggle is per-User or Space-wide.
    pub scope: LabsScope,
    /// Effective boolean state for this caller.
    pub enabled: bool,
    /// Deployment-layer base state before any persisted Labs override.
    pub base_enabled: bool,
    /// Persisted override in the Space Record, when explicitly set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub override_enabled: Option<bool>,
    /// Whether this caller holds authority to modify this toggle.
    pub can_edit: bool,
    /// Whether deployment `ForceOff` locked this feature off.
    pub locked_off: bool,
    /// Why the feature evaluated to `enabled`.
    pub reason: FlagReason,
}

/// One visible feature flag evaluation entry for CLI diagnostics (`--all`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct FeatureFlagDetailView {
    /// Canonical flag key.
    pub key: String,
    /// Lifecycle stage (`ops`, `wip`, or `labs`).
    pub stage: FlagStage,
    /// Effective boolean state.
    pub enabled: bool,
    /// Whether deployment `ForceOff` locked this feature off.
    pub locked_off: bool,
    /// Why the feature evaluated to `enabled`.
    pub reason: FlagReason,
}

/// The public answer of `labs_set`: the updated experimental feature view plus
/// the deployment ruleset revision it was evaluated against.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct LabsSetResult {
    /// Deployment ruleset revision at the time of the write.
    pub revision: u64,
    /// Updated view of the modified experimental feature.
    pub lab: LabFlagView,
}

/// The Space settings an update changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceUpdateResult {
    /// Whether a Bot answers a new Space's first Message.
    pub welcome_bot: bool,
    /// Whether Standing Work is paused.
    pub standing_work_paused: bool,
    /// Whether Members may connect Personal Providers.
    pub allow_personal_providers: bool,
    /// The User who asked.
    pub user: Id,
}

/// The Desktop quotas an update recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceQuotasUpdateResult {
    /// How many Desktops one User may create.
    pub desktops_per_user: u32,
    /// How many the Space may create.
    pub desktops_per_space: u32,
    /// The deployment's maximum per-User Desktop quota, when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_desktops_per_user: Option<u32>,
    /// The deployment's maximum per-Space Desktop quota, when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_desktops_per_space: Option<u32>,
    /// The User who asked.
    pub user: Id,
}

/// The Users a role change or transfer read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct UserRoleResult {
    /// The User whose command it was.
    pub user: Id,
    /// Every User with their current roles.
    pub users: Vec<UserView>,
}

/// The answer of one OAuth client change.
///
/// A set fills the public half in; a clear leaves it out and says so with
/// `cleared`. `user` names the command's owner so a retry replays only to
/// them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpOAuthClientResult {
    /// The server.
    pub server: Id,
    /// The configured client identifier; absent once the command cleared it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_id: Option<String>,
    /// Whether the Vault holds the configured client's secret.
    pub has_secret: bool,
    /// How the configured client authenticates at the token endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_method: Option<neha::record::OAuthTokenAuthMethod>,
    /// Whether the configured client sends the RFC 8707 `resource`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub send_resource: Option<bool>,
    /// The scope the configured client asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scopes: Option<String>,
    /// Where the configuration came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<McpOAuthClientSource>,
    /// Whether the command removed the configuration instead of setting one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cleared: bool,
    /// The User whose command it was.
    pub user: Id,
}

/// The OAuth client a server would sign in with, and the redirect URI an Admin
/// registers at its authorization server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpOAuthInfoResult {
    /// The server.
    pub server: Id,
    /// The address the server answers at.
    pub url: String,
    /// The issuer its authorization metadata names.
    pub issuer: String,
    /// The redirect URI the authorization server must accept.
    pub redirect_uri: String,
    /// Whether the server registers clients dynamically.
    pub registration_supported: bool,
    /// Whether the authorization server accepts a Client ID Metadata Document
    /// as the client identifier.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub client_id_metadata_document_supported: bool,
    /// The scopes its authorization metadata advertises.
    pub scopes_supported: Vec<String>,
    /// The client a sign-in would use; absent when discovery must register one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oauth_client: Option<McpOAuthClientView>,
    /// Whether a sign-in can start now.
    pub sign_in_ready: bool,
    /// Why it cannot, when it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<McpOAuthInfoReason>,
}

/// Why an MCP server's sign-in cannot start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpOAuthInfoReason {
    /// The authorization server registers no clients, so an Admin must
    /// configure one for it.
    ClientRequired,
    /// The server's authorization metadata could not be read. The info command
    /// answers a failed read as an unavailable error; the value stays in the
    /// closed vocabulary so a client can show an older Space's reason.
    AuthUnavailable,
}

/// How one recommended plugin of a template stands in this Space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum BotTemplatePluginState {
    /// The plugin is installed in the Space and enabled.
    Installed,
    /// The plugin is installable but not enabled for the Space.
    Available,
    /// The plugin identifier names no plugin this Space knows.
    Unknown,
}

/// One recommended plugin of a template as `bot_template_preview` matches it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplatePluginStatus {
    /// The plugin identifier the template recommends.
    pub plugin_id: String,
    /// The plugin's display name from the template.
    pub name: String,
    /// Why the template recommends the plugin.
    pub reason: String,
    /// Whether the Space has the plugin installed, can install it, or cannot
    /// resolve it.
    pub state: BotTemplatePluginState,
    /// The installed plugin a matching enabled or disabled plugin names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub installed_plugin: Option<Id>,
    /// Whether the caller may enable or install the plugin now.
    pub can_install: bool,
}

/// The answer of `bot_template_preview`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplatePreviewResult {
    /// The template file's lowercase hex SHA-256 digest.
    pub file: String,
    /// The template file's size in bytes.
    pub size: u64,
    /// The template's bounded summary and counts.
    pub template: BotTemplateSummary,
    /// Each recommended plugin's standing in this Space.
    pub plugins: Vec<BotTemplatePluginStatus>,
    /// Whether the caller may install recommended plugins into the Space.
    pub can_install_plugins: bool,
    /// Whether this Space keeps skills as instructions only and never runs
    /// their scripts.
    pub skills_instructions_only: bool,
    /// Every scan hit, both blocking and soft.
    pub warnings: Vec<TemplateSecretHit>,
    /// Whether a hard-blocked credential keeps the template from importing.
    pub hard_blocked: bool,
}

/// The answer of `bot_template_export`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplateExportResult {
    /// The stored `.neha-bot` file's lowercase hex SHA-256 digest.
    pub file: String,
    /// A safe file name ending in `.neha-bot`.
    pub file_name: String,
    /// The template's name.
    pub name: String,
    /// The stored template's size in bytes.
    pub size: u64,
    /// Every scan hit, both blocking and soft.
    pub warnings: Vec<TemplateSecretHit>,
}

/// The answer of `bot_template_import`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplateImportResult {
    /// The new Bot.
    pub bot: Id,
    /// The new Bot's Chat with its owner.
    pub chat: Id,
    /// The Computer the new Bot works on.
    pub computer: Id,
    /// The name the new Bot was created with.
    pub name: String,
    /// Every scan hit, both blocking and soft.
    pub warnings: Vec<TemplateSecretHit>,
    /// The recommended plugins the import enabled for the new Bot.
    pub enabled_plugins: Vec<String>,
    /// The recommended plugins the import skipped.
    pub skipped_plugins: Vec<String>,
}

/// The answer of `bot_template_publish`.
///
/// The raw bearer token and the public URL stay out of the command result and
/// its recorded copy; the owner reads the link through `bot_template_status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplatePublishResult {
    /// The Bot whose public template link was published.
    pub bot: Id,
}

/// The answer of `bot_template_status`.
///
/// Only the Bot's owner may read it. Every field but `bot` is absent when the
/// Bot never published a link; a revoked link keeps its timestamps but no URL
/// or snapshot digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplateStatusResult {
    /// The Bot whose public template link was read.
    pub bot: Id,
    /// The public link URL while the link is active and the deployment serves
    /// public template links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    /// When the Bot first published its link, kept across updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub published_at: Option<Timestamp>,
    /// When the link last changed, or `None` when it was never published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub updated_at: Option<Timestamp>,
    /// When the owner revoked the link, or `None` while it is active or was
    /// never published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revoked_at: Option<Timestamp>,
    /// The lowercase hex SHA-256 of the published snapshot bytes, when one is
    /// stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot: Option<String>,
}

/// The answer of `bot_template_revoke`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplateRevokeResult {
    /// The Bot whose public template link was revoked.
    pub bot: Id,
    /// Whether an active link was revoked; `false` when none was active.
    pub revoked: bool,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::*;

    #[test]
    fn every_command_variant_has_a_declared_result() {
        use neha::surface::CommandCall;

        // Exhaustive over `CommandCall`: a new variant fails to compile until
        // it declares the map entry that answers it, and the arm looks that
        // entry up at runtime so a renamed or missing entry panics when the
        // arm is exercised. Every unit variant is exercised below.
        fn declared_result(command: &CommandCall) -> &'static str {
            match command {
                CommandCall::NotificationList => {
                    result_type("notification_list").expect("the map answers notification_list");
                    "notification_list"
                }
                CommandCall::NotificationMute { .. } => {
                    result_type("notification_mute").expect("the map answers notification_mute");
                    "notification_mute"
                }
                CommandCall::PreferenceList => {
                    result_type("preference_list").expect("the map answers preference_list");
                    "preference_list"
                }
                CommandCall::PreferenceSet { .. } => {
                    result_type("preference_set").expect("the map answers preference_set");
                    "preference_set"
                }
                CommandCall::PreferenceApprovalModeSet { .. } => {
                    result_type("preference_approval_mode_set")
                        .expect("the map answers preference_approval_mode_set");
                    "preference_approval_mode_set"
                }
                CommandCall::ApprovalExceptionAdd { .. } => {
                    result_type("approval_exception_add")
                        .expect("the map answers approval_exception_add");
                    "approval_exception_add"
                }
                CommandCall::ApprovalExceptionRemove { .. } => {
                    result_type("approval_exception_remove")
                        .expect("the map answers approval_exception_remove");
                    "approval_exception_remove"
                }
                CommandCall::ApprovalExceptionToggle { .. } => {
                    result_type("approval_exception_toggle")
                        .expect("the map answers approval_exception_toggle");
                    "approval_exception_toggle"
                }
                CommandCall::SpaceReviewModelSet { .. } => {
                    result_type("space_review_model_set")
                        .expect("the map answers space_review_model_set");
                    "space_review_model_set"
                }
                CommandCall::PresenceReport { .. } => {
                    result_type("presence_report").expect("the map answers presence_report");
                    "presence_report"
                }
                CommandCall::StandingWorkList { .. } => {
                    result_type("standing_work_list").expect("the map answers standing_work_list");
                    "standing_work_list"
                }
                CommandCall::StandingWorkCreate(..) => {
                    result_type("standing_work_create")
                        .expect("the map answers standing_work_create");
                    "standing_work_create"
                }
                CommandCall::StandingWorkUpdate(..) => {
                    result_type("standing_work_update")
                        .expect("the map answers standing_work_update");
                    "standing_work_update"
                }
                CommandCall::StandingWorkRemove { .. } => {
                    result_type("standing_work_remove")
                        .expect("the map answers standing_work_remove");
                    "standing_work_remove"
                }
                CommandCall::StandingWorkRun { .. } => {
                    result_type("standing_work_run").expect("the map answers standing_work_run");
                    "standing_work_run"
                }
                CommandCall::StandingWorkHistory { .. } => {
                    result_type("standing_work_history")
                        .expect("the map answers standing_work_history");
                    "standing_work_history"
                }
                CommandCall::ProviderAdd(..) => {
                    result_type("provider_add").expect("the map answers provider_add");
                    "provider_add"
                }
                CommandCall::ProviderConnect(..) => {
                    result_type("provider_connect").expect("the map answers provider_connect");
                    "provider_connect"
                }
                CommandCall::ProviderRefresh { .. } => {
                    result_type("provider_refresh").expect("the map answers provider_refresh");
                    "provider_refresh"
                }
                CommandCall::ProviderEdit(..) => {
                    result_type("provider_edit").expect("the map answers provider_edit");
                    "provider_edit"
                }
                CommandCall::ProviderRemove { .. } => {
                    result_type("provider_remove").expect("the map answers provider_remove");
                    "provider_remove"
                }
                CommandCall::CatalogList => {
                    result_type("catalog_list").expect("the map answers catalog_list");
                    "catalog_list"
                }
                CommandCall::CatalogShow { .. } => {
                    result_type("catalog_show").expect("the map answers catalog_show");
                    "catalog_show"
                }
                CommandCall::CatalogSearch(_) => {
                    result_type("catalog_search").expect("the map answers catalog_search");
                    "catalog_search"
                }
                CommandCall::CatalogStatus => {
                    result_type("catalog_status").expect("the map answers catalog_status");
                    "catalog_status"
                }
                CommandCall::CatalogRefresh => {
                    result_type("catalog_refresh").expect("the map answers catalog_refresh");
                    "catalog_refresh"
                }
                CommandCall::ProviderList => {
                    result_type("provider_list").expect("the map answers provider_list");
                    "provider_list"
                }
                CommandCall::ModelList => {
                    result_type("model_list").expect("the map answers model_list");
                    "model_list"
                }
                CommandCall::ModelDefault { .. } => {
                    result_type("model_default").expect("the map answers model_default");
                    "model_default"
                }
                CommandCall::ModelSet(..) => {
                    result_type("model_set").expect("the map answers model_set");
                    "model_set"
                }
                CommandCall::ModelSetEnabled(..) => {
                    result_type("model_set_enabled").expect("the map answers model_set_enabled");
                    "model_set_enabled"
                }
                CommandCall::ModelReset { .. } => {
                    result_type("model_reset").expect("the map answers model_reset");
                    "model_reset"
                }
                CommandCall::ProviderPreview(..) => {
                    result_type("provider_preview").expect("the map answers provider_preview");
                    "provider_preview"
                }
                CommandCall::ProviderTest(..) => {
                    result_type("provider_test").expect("the map answers provider_test");
                    "provider_test"
                }
                CommandCall::UsageSummary(..) => {
                    result_type("usage_summary").expect("the map answers usage_summary");
                    "usage_summary"
                }
                CommandCall::QuotaStatus => {
                    result_type("quota_status").expect("the map answers quota_status");
                    "quota_status"
                }
                CommandCall::SpaceQuotaGet => {
                    result_type("space_quota_get").expect("the map answers space_quota_get");
                    "space_quota_get"
                }
                CommandCall::SpaceQuotaDefaultSet(..) => {
                    result_type("space_quota_default_set")
                        .expect("the map answers space_quota_default_set");
                    "space_quota_default_set"
                }
                CommandCall::SpaceQuotaMemberSet(..) => {
                    result_type("space_quota_member_set")
                        .expect("the map answers space_quota_member_set");
                    "space_quota_member_set"
                }
                CommandCall::ComputerAdd { .. } => {
                    result_type("computer_add").expect("the map answers computer_add");
                    "computer_add"
                }
                CommandCall::ComputerList => {
                    result_type("computer_list").expect("the map answers computer_list");
                    "computer_list"
                }
                CommandCall::ProcessSessionList(..) => {
                    result_type("process_session_list")
                        .expect("the map answers process_session_list");
                    "process_session_list"
                }
                CommandCall::ProcessSessionInspect(..) => {
                    result_type("process_session_inspect")
                        .expect("the map answers process_session_inspect");
                    "process_session_inspect"
                }
                CommandCall::ProcessSessionStop(..) => {
                    result_type("process_session_stop")
                        .expect("the map answers process_session_stop");
                    "process_session_stop"
                }
                CommandCall::ComputerCreate(..) => {
                    result_type("computer_create").expect("the map answers computer_create");
                    "computer_create"
                }
                CommandCall::ComputerUpdate(..) => {
                    result_type("computer_update").expect("the map answers computer_update");
                    "computer_update"
                }
                CommandCall::ComputerExecutionPolicySet { .. } => {
                    result_type("computer_execution_policy_set")
                        .expect("the map answers computer_execution_policy_set");
                    "computer_execution_policy_set"
                }
                CommandCall::ComputerPermissionRequest { .. } => {
                    result_type("computer_permission_request")
                        .expect("the map answers computer_permission_request");
                    "computer_permission_request"
                }
                CommandCall::ComputerMcpConfigGet { .. } => {
                    result_type("computer_mcp_config_get")
                        .expect("the map answers computer_mcp_config_get");
                    "computer_mcp_config_get"
                }
                CommandCall::ComputerMcpConfigSet { .. } => {
                    result_type("computer_mcp_config_set")
                        .expect("the map answers computer_mcp_config_set");
                    "computer_mcp_config_set"
                }
                CommandCall::ComputerRename { .. } => {
                    result_type("computer_rename").expect("the map answers computer_rename");
                    "computer_rename"
                }
                CommandCall::ComputerReset { .. } => {
                    result_type("computer_reset").expect("the map answers computer_reset");
                    "computer_reset"
                }
                CommandCall::ComputerRevoke { .. } => {
                    result_type("computer_revoke").expect("the map answers computer_revoke");
                    "computer_revoke"
                }
                CommandCall::ComputerGrantAdd { .. } => {
                    result_type("computer_grant_add").expect("the map answers computer_grant_add");
                    "computer_grant_add"
                }
                CommandCall::ComputerGrantRemove { .. } => {
                    result_type("computer_grant_remove")
                        .expect("the map answers computer_grant_remove");
                    "computer_grant_remove"
                }
                CommandCall::ComputerCapabilities => {
                    result_type("computer_capabilities")
                        .expect("the map answers computer_capabilities");
                    "computer_capabilities"
                }
                CommandCall::ComputerWake { .. } => {
                    result_type("computer_wake").expect("the map answers computer_wake");
                    "computer_wake"
                }
                CommandCall::ComputerStop { .. } => {
                    result_type("computer_stop").expect("the map answers computer_stop");
                    "computer_stop"
                }
                CommandCall::ComputerAdminInventory => {
                    result_type("computer_admin_inventory")
                        .expect("the map answers computer_admin_inventory");
                    "computer_admin_inventory"
                }
                CommandCall::ComputerAdminStop { .. } => {
                    result_type("computer_admin_stop")
                        .expect("the map answers computer_admin_stop");
                    "computer_admin_stop"
                }
                CommandCall::ComputerDelete { .. } => {
                    result_type("computer_delete").expect("the map answers computer_delete");
                    "computer_delete"
                }
                CommandCall::ComputerSshProbe(..) => {
                    result_type("computer_ssh_probe").expect("the map answers computer_ssh_probe");
                    "computer_ssh_probe"
                }
                CommandCall::ComputerSshCreate(..) => {
                    result_type("computer_ssh_create")
                        .expect("the map answers computer_ssh_create");
                    "computer_ssh_create"
                }
                CommandCall::ComputerSshUpdate(..) => {
                    result_type("computer_ssh_update")
                        .expect("the map answers computer_ssh_update");
                    "computer_ssh_update"
                }
                CommandCall::BotCreate(..) => {
                    result_type("bot_create").expect("the map answers bot_create");
                    "bot_create"
                }
                CommandCall::BotUpdate(..) => {
                    result_type("bot_update").expect("the map answers bot_update");
                    "bot_update"
                }
                CommandCall::BotSharing(..) => {
                    result_type("bot_sharing").expect("the map answers bot_sharing");
                    "bot_sharing"
                }
                CommandCall::BotDelete { .. } => {
                    result_type("bot_delete").expect("the map answers bot_delete");
                    "bot_delete"
                }
                CommandCall::BotMove { .. } => {
                    result_type("bot_move").expect("the map answers bot_move");
                    "bot_move"
                }
                CommandCall::BotList => {
                    result_type("bot_list").expect("the map answers bot_list");
                    "bot_list"
                }
                CommandCall::BotShow { .. } => {
                    result_type("bot_show").expect("the map answers bot_show");
                    "bot_show"
                }
                CommandCall::BotTemplateExport(..) => {
                    result_type("bot_template_export")
                        .expect("the map answers bot_template_export");
                    "bot_template_export"
                }
                CommandCall::BotTemplatePreview(..) => {
                    result_type("bot_template_preview")
                        .expect("the map answers bot_template_preview");
                    "bot_template_preview"
                }
                CommandCall::BotTemplateImport(..) => {
                    result_type("bot_template_import")
                        .expect("the map answers bot_template_import");
                    "bot_template_import"
                }
                CommandCall::BotTemplatePublish(..) => {
                    result_type("bot_template_publish")
                        .expect("the map answers bot_template_publish");
                    "bot_template_publish"
                }
                CommandCall::BotTemplateStatus(..) => {
                    result_type("bot_template_status")
                        .expect("the map answers bot_template_status");
                    "bot_template_status"
                }
                CommandCall::BotTemplateRevoke(..) => {
                    result_type("bot_template_revoke")
                        .expect("the map answers bot_template_revoke");
                    "bot_template_revoke"
                }
                CommandCall::ChatList => {
                    result_type("chat_list").expect("the map answers chat_list");
                    "chat_list"
                }
                CommandCall::ConversationList => {
                    result_type("conversation_list").expect("the map answers conversation_list");
                    "conversation_list"
                }
                CommandCall::GroupCreate(..) => {
                    result_type("group_create").expect("the map answers group_create");
                    "group_create"
                }
                CommandCall::GroupUpdate(..) => {
                    result_type("group_update").expect("the map answers group_update");
                    "group_update"
                }
                CommandCall::GroupList => {
                    result_type("group_list").expect("the map answers group_list");
                    "group_list"
                }
                CommandCall::GroupShow { .. } => {
                    result_type("group_show").expect("the map answers group_show");
                    "group_show"
                }
                CommandCall::GroupGrantSet { .. } => {
                    result_type("group_grant_set").expect("the map answers group_grant_set");
                    "group_grant_set"
                }
                CommandCall::GroupGrantRevoke { .. } => {
                    result_type("group_grant_revoke").expect("the map answers group_grant_revoke");
                    "group_grant_revoke"
                }
                CommandCall::GroupBotSubscribe { .. } => {
                    result_type("group_bot_subscribe")
                        .expect("the map answers group_bot_subscribe");
                    "group_bot_subscribe"
                }
                CommandCall::GroupThreadsList { .. } => {
                    result_type("group_threads_list").expect("the map answers group_threads_list");
                    "group_threads_list"
                }
                CommandCall::GroupMemberAdd { .. } => {
                    result_type("group_member_add").expect("the map answers group_member_add");
                    "group_member_add"
                }
                CommandCall::GroupMemberRemove { .. } => {
                    result_type("group_member_remove")
                        .expect("the map answers group_member_remove");
                    "group_member_remove"
                }
                CommandCall::GroupLeave { .. } => {
                    result_type("group_leave").expect("the map answers group_leave");
                    "group_leave"
                }
                CommandCall::GroupDelete { .. } => {
                    result_type("group_delete").expect("the map answers group_delete");
                    "group_delete"
                }
                CommandCall::TaskCreate { .. } => {
                    result_type("task_create").expect("the map answers task_create");
                    "task_create"
                }
                CommandCall::TaskPromote { .. } => {
                    result_type("task_promote").expect("the map answers task_promote");
                    "task_promote"
                }
                CommandCall::TaskUpdate { .. } => {
                    result_type("task_update").expect("the map answers task_update");
                    "task_update"
                }
                CommandCall::TaskList { .. } => {
                    result_type("task_list").expect("the map answers task_list");
                    "task_list"
                }
                CommandCall::TaskShow { .. } => {
                    result_type("task_show").expect("the map answers task_show");
                    "task_show"
                }
                CommandCall::TaskCancel { .. } => {
                    result_type("task_cancel").expect("the map answers task_cancel");
                    "task_cancel"
                }
                CommandCall::TaskReopen { .. } => {
                    result_type("task_reopen").expect("the map answers task_reopen");
                    "task_reopen"
                }
                CommandCall::BoardCreate { .. } => {
                    result_type("board_create").expect("the map answers board_create");
                    "board_create"
                }
                CommandCall::BoardUpdate { .. } => {
                    result_type("board_update").expect("the map answers board_update");
                    "board_update"
                }
                CommandCall::BoardDelete { .. } => {
                    result_type("board_delete").expect("the map answers board_delete");
                    "board_delete"
                }
                CommandCall::BoardGrantSet { .. } => "board_grant_set",
                CommandCall::BoardGrantRevoke { .. } => "board_grant_revoke",
                CommandCall::BoardArchive { .. } => "board_archive",
                CommandCall::BoardCanvasSave { .. } => {
                    result_type("board_canvas_save").expect("the map answers board_canvas_save");
                    "board_canvas_save"
                }
                CommandCall::BoardLibrary { .. } => {
                    result_type("board_library").expect("the map answers board_library");
                    "board_library"
                }
                CommandCall::BoardFileDelete { .. } => {
                    result_type("board_file_delete").expect("the map answers board_file_delete");
                    "board_file_delete"
                }
                CommandCall::BoardList { .. } => {
                    result_type("board_list").expect("the map answers board_list");
                    "board_list"
                }
                CommandCall::BoardShow { .. } => {
                    result_type("board_show").expect("the map answers board_show");
                    "board_show"
                }
                CommandCall::GroupCanvasSave { .. } => {
                    result_type("group_canvas_save").expect("the map answers group_canvas_save");
                    "group_canvas_save"
                }
                CommandCall::ChatOpen { .. } => {
                    result_type("chat_open").expect("the map answers chat_open");
                    "chat_open"
                }
                CommandCall::FileList { .. } => {
                    result_type("file_list").expect("the map answers file_list");
                    "file_list"
                }
                CommandCall::PageShow { .. } => {
                    result_type("page_show").expect("the map answers page_show");
                    "page_show"
                }
                CommandCall::PageLibrary { .. } => {
                    result_type("page_library").expect("the map answers page_library");
                    "page_library"
                }
                CommandCall::PageSharing { .. } => {
                    result_type("page_sharing").expect("the map answers page_sharing");
                    "page_sharing"
                }
                CommandCall::PageRename { .. } => {
                    result_type("page_rename").expect("the map answers page_rename");
                    "page_rename"
                }
                CommandCall::PageDelete { .. } => {
                    result_type("page_delete").expect("the map answers page_delete");
                    "page_delete"
                }
                CommandCall::PagePublicLinkEnable { .. } => {
                    result_type("page_public_link_enable")
                        .expect("the map answers page_public_link_enable");
                    "page_public_link_enable"
                }
                CommandCall::PagePublicLinkRevoke { .. } => {
                    result_type("page_public_link_revoke")
                        .expect("the map answers page_public_link_revoke");
                    "page_public_link_revoke"
                }
                CommandCall::LibraryPinSet { .. } => {
                    result_type("library_pin_set").expect("the map answers library_pin_set");
                    "library_pin_set"
                }
                CommandCall::ChatRead { .. } => {
                    result_type("chat_read").expect("the map answers chat_read");
                    "chat_read"
                }
                CommandCall::ConversationRead { .. } => {
                    result_type("conversation_read").expect("the map answers conversation_read");
                    "conversation_read"
                }
                CommandCall::Search(..) => {
                    result_type("search").expect("the map answers search");
                    "search"
                }
                CommandCall::MessageSend(..) => {
                    result_type("message_send").expect("the map answers message_send");
                    "message_send"
                }
                CommandCall::RunShow { .. } => {
                    result_type("run_show").expect("the map answers run_show");
                    "run_show"
                }
                CommandCall::RunStop { .. } => {
                    result_type("run_stop").expect("the map answers run_stop");
                    "run_stop"
                }
                CommandCall::RunList(..) => {
                    result_type("run_list").expect("the map answers run_list");
                    "run_list"
                }
                CommandCall::RunTrace(..) => {
                    result_type("run_trace").expect("the map answers run_trace");
                    "run_trace"
                }
                CommandCall::RunItemDetail(..) => {
                    result_type("run_item_detail").expect("the map answers run_item_detail");
                    "run_item_detail"
                }
                CommandCall::SubagentList { .. } => {
                    result_type("subagent_list").expect("the map answers subagent_list");
                    "subagent_list"
                }
                CommandCall::SubagentShow { .. } => {
                    result_type("subagent_show").expect("the map answers subagent_show");
                    "subagent_show"
                }
                CommandCall::SubagentStop { .. } => {
                    result_type("subagent_stop").expect("the map answers subagent_stop");
                    "subagent_stop"
                }
                CommandCall::AttentionList => {
                    result_type("attention_list").expect("the map answers attention_list");
                    "attention_list"
                }
                CommandCall::ChatSuggestions { .. } => {
                    result_type("chat_suggestions").expect("the map answers chat_suggestions");
                    "chat_suggestions"
                }
                CommandCall::DigestSnapshot { .. } => {
                    result_type("digest_snapshot").expect("the map answers digest_snapshot");
                    "digest_snapshot"
                }
                CommandCall::DigestAck { .. } => {
                    result_type("digest_ack").expect("the map answers digest_ack");
                    "digest_ack"
                }
                CommandCall::ApprovalList { .. } => {
                    result_type("approval_list").expect("the map answers approval_list");
                    "approval_list"
                }
                CommandCall::ApprovalDecide { .. } => {
                    result_type("approval_decide").expect("the map answers approval_decide");
                    "approval_decide"
                }
                CommandCall::QuestionDecide { .. } => {
                    result_type("question_decide").expect("the map answers question_decide");
                    "question_decide"
                }
                CommandCall::QuestionList { .. } => {
                    result_type("question_list").expect("the map answers question_list");
                    "question_list"
                }
                CommandCall::TakeoverDecide { .. } => {
                    result_type("takeover_decide").expect("the map answers takeover_decide");
                    "takeover_decide"
                }
                CommandCall::ControlRelease { .. } => {
                    result_type("control_release").expect("the map answers control_release");
                    "control_release"
                }
                CommandCall::RuleList { .. } => {
                    result_type("rule_list").expect("the map answers rule_list");
                    "rule_list"
                }
                CommandCall::RuleAdd { .. } => {
                    result_type("rule_add").expect("the map answers rule_add");
                    "rule_add"
                }
                CommandCall::RuleRemove { .. } => {
                    result_type("rule_remove").expect("the map answers rule_remove");
                    "rule_remove"
                }
                CommandCall::SkillAdd(..) => {
                    result_type("skill_add").expect("the map answers skill_add");
                    "skill_add"
                }
                CommandCall::SkillList { .. } => {
                    result_type("skill_list").expect("the map answers skill_list");
                    "skill_list"
                }
                CommandCall::SkillDetail { .. } => {
                    result_type("skill_detail").expect("the map answers skill_detail");
                    "skill_detail"
                }
                CommandCall::SkillUpdate(..) => {
                    result_type("skill_update").expect("the map answers skill_update");
                    "skill_update"
                }
                CommandCall::SkillRemove { .. } => {
                    result_type("skill_remove").expect("the map answers skill_remove");
                    "skill_remove"
                }
                CommandCall::BotSkillEnable { .. } => {
                    result_type("bot_skill_enable").expect("the map answers bot_skill_enable");
                    "bot_skill_enable"
                }
                CommandCall::BotSkillDisable { .. } => {
                    result_type("bot_skill_disable").expect("the map answers bot_skill_disable");
                    "bot_skill_disable"
                }
                CommandCall::McpAdd(..) => {
                    result_type("mcp_add").expect("the map answers mcp_add");
                    "mcp_add"
                }
                CommandCall::McpList => {
                    result_type("mcp_list").expect("the map answers mcp_list");
                    "mcp_list"
                }
                CommandCall::McpTools { .. } => {
                    result_type("mcp_tools").expect("the map answers mcp_tools");
                    "mcp_tools"
                }
                CommandCall::McpAppCall(..) => {
                    result_type("mcp_app_call").expect("the map answers mcp_app_call");
                    "mcp_app_call"
                }
                CommandCall::McpAppResource(..) => {
                    result_type("mcp_app_resource").expect("the map answers mcp_app_resource");
                    "mcp_app_resource"
                }
                CommandCall::McpRemove { .. } => {
                    result_type("mcp_remove").expect("the map answers mcp_remove");
                    "mcp_remove"
                }
                CommandCall::McpConnect { .. } => {
                    result_type("mcp_connect").expect("the map answers mcp_connect");
                    "mcp_connect"
                }
                CommandCall::McpSignInStart(..) => {
                    result_type("mcp_sign_in_start").expect("the map answers mcp_sign_in_start");
                    "mcp_sign_in_start"
                }
                CommandCall::McpSignInStatus { .. } => {
                    result_type("mcp_sign_in_status").expect("the map answers mcp_sign_in_status");
                    "mcp_sign_in_status"
                }
                CommandCall::McpSignInFinish { .. } => {
                    result_type("mcp_sign_in_finish").expect("the map answers mcp_sign_in_finish");
                    "mcp_sign_in_finish"
                }
                CommandCall::McpOAuthClientSet { .. } => {
                    result_type("mcp_oauth_client_set")
                        .expect("the map answers mcp_oauth_client_set");
                    "mcp_oauth_client_set"
                }
                CommandCall::McpOAuthClientClear { .. } => {
                    result_type("mcp_oauth_client_clear")
                        .expect("the map answers mcp_oauth_client_clear");
                    "mcp_oauth_client_clear"
                }
                CommandCall::McpOAuthInfo { .. } => {
                    result_type("mcp_oauth_info").expect("the map answers mcp_oauth_info");
                    "mcp_oauth_info"
                }
                CommandCall::BotMcpEnable { .. } => {
                    result_type("bot_mcp_enable").expect("the map answers bot_mcp_enable");
                    "bot_mcp_enable"
                }
                CommandCall::BotMcpDisable { .. } => {
                    result_type("bot_mcp_disable").expect("the map answers bot_mcp_disable");
                    "bot_mcp_disable"
                }
                CommandCall::PluginInstallPinned { .. } => {
                    result_type("plugin_install_pinned")
                        .expect("the map answers plugin_install_pinned");
                    "plugin_install_pinned"
                }
                CommandCall::PluginDetail { .. } => {
                    result_type("plugin_detail").expect("the map answers plugin_detail");
                    "plugin_detail"
                }
                CommandCall::PluginPreview { .. } => {
                    result_type("plugin_preview").expect("the map answers plugin_preview");
                    "plugin_preview"
                }
                CommandCall::PluginBrowse { .. } => {
                    result_type("plugin_browse").expect("the map answers plugin_browse");
                    "plugin_browse"
                }
                CommandCall::PluginPreviewIndex { .. } => {
                    result_type("plugin_preview_index")
                        .expect("the map answers plugin_preview_index");
                    "plugin_preview_index"
                }
                CommandCall::PluginInstallIndex { .. } => {
                    result_type("plugin_install_index")
                        .expect("the map answers plugin_install_index");
                    "plugin_install_index"
                }
                CommandCall::PluginPreviewUrl(..) => {
                    result_type("plugin_preview_url").expect("the map answers plugin_preview_url");
                    "plugin_preview_url"
                }
                CommandCall::PluginInstallUrl(..) => {
                    result_type("plugin_install_url").expect("the map answers plugin_install_url");
                    "plugin_install_url"
                }
                CommandCall::PublicDirectorySearch { .. } => {
                    result_type("public_directory_search")
                        .expect("the map answers public_directory_search");
                    "public_directory_search"
                }
                CommandCall::PluginList => {
                    result_type("plugin_list").expect("the map answers plugin_list");
                    "plugin_list"
                }
                CommandCall::PluginRemove { .. } => {
                    result_type("plugin_remove").expect("the map answers plugin_remove");
                    "plugin_remove"
                }
                CommandCall::PluginEnable { .. } => {
                    result_type("plugin_enable").expect("the map answers plugin_enable");
                    "plugin_enable"
                }
                CommandCall::PluginDisable { .. } => {
                    result_type("plugin_disable").expect("the map answers plugin_disable");
                    "plugin_disable"
                }
                CommandCall::MemoryList { .. } => {
                    result_type("memory_list").expect("the map answers memory_list");
                    "memory_list"
                }
                CommandCall::MemorySave { .. } => {
                    result_type("memory_save").expect("the map answers memory_save");
                    "memory_save"
                }
                CommandCall::MemoryRemove { .. } => {
                    result_type("memory_remove").expect("the map answers memory_remove");
                    "memory_remove"
                }
                CommandCall::VaultList { .. } => {
                    result_type("vault_list").expect("the map answers vault_list");
                    "vault_list"
                }
                CommandCall::VaultSet(..) => {
                    result_type("vault_set").expect("the map answers vault_set");
                    "vault_set"
                }
                CommandCall::VaultRemove { .. } => {
                    result_type("vault_remove").expect("the map answers vault_remove");
                    "vault_remove"
                }
                CommandCall::VaultSubmit { .. } => {
                    result_type("vault_submit").expect("the map answers vault_submit");
                    "vault_submit"
                }
                CommandCall::VaultSubmitScoped(_) => {
                    result_type("vault_submit_scoped")
                        .expect("the map answers vault_submit_scoped");
                    "vault_submit_scoped"
                }
                CommandCall::VaultDecline { .. } => {
                    result_type("vault_decline").expect("the map answers vault_decline");
                    "vault_decline"
                }
                CommandCall::VaultUpdate(..) => {
                    result_type("vault_update").expect("the map answers vault_update");
                    "vault_update"
                }
                CommandCall::VaultReplace { .. } => {
                    result_type("vault_replace").expect("the map answers vault_replace");
                    "vault_replace"
                }
                CommandCall::UserList => {
                    result_type("user_list").expect("the map answers user_list");
                    "user_list"
                }
                CommandCall::SpaceSettings => {
                    result_type("space_settings").expect("the map answers space_settings");
                    "space_settings"
                }
                CommandCall::SpaceInfo => {
                    result_type("space_info").expect("the map answers space_info");
                    "space_info"
                }
                CommandCall::FeatureFlags => {
                    result_type("feature_flags").expect("the map answers feature_flags");
                    "feature_flags"
                }
                CommandCall::LabsSet(_) => {
                    result_type("labs_set").expect("the map answers labs_set");
                    "labs_set"
                }
                CommandCall::SpaceUpdate { .. } => {
                    result_type("space_update").expect("the map answers space_update");
                    "space_update"
                }
                CommandCall::SpaceQuotasUpdate { .. } => {
                    result_type("space_quotas_update")
                        .expect("the map answers space_quotas_update");
                    "space_quotas_update"
                }
                CommandCall::UserSetRole { .. } => {
                    result_type("user_set_role").expect("the map answers user_set_role");
                    "user_set_role"
                }
                CommandCall::UserTransfer { .. } => {
                    result_type("user_transfer").expect("the map answers user_transfer");
                    "user_transfer"
                }
            }
        }

        let unit_results = [
            (&CommandCall::NotificationList, "notification_list"),
            (&CommandCall::PreferenceList, "preference_list"),
            (&CommandCall::CatalogList, "catalog_list"),
            (&CommandCall::CatalogStatus, "catalog_status"),
            (&CommandCall::CatalogRefresh, "catalog_refresh"),
            (&CommandCall::ProviderList, "provider_list"),
            (&CommandCall::ModelList, "model_list"),
            (&CommandCall::QuotaStatus, "quota_status"),
            (&CommandCall::SpaceQuotaGet, "space_quota_get"),
            (&CommandCall::ComputerList, "computer_list"),
            (&CommandCall::ComputerCapabilities, "computer_capabilities"),
            (
                &CommandCall::ComputerAdminInventory,
                "computer_admin_inventory",
            ),
            (&CommandCall::BotList, "bot_list"),
            (&CommandCall::ChatList, "chat_list"),
            (&CommandCall::ConversationList, "conversation_list"),
            (&CommandCall::GroupList, "group_list"),
            (&CommandCall::BoardList { archived: false }, "board_list"),
            (&CommandCall::AttentionList, "attention_list"),
            (
                &CommandCall::DigestSnapshot { locale: None },
                "digest_snapshot",
            ),
            (&CommandCall::DigestAck { up_to_seq: None }, "digest_ack"),
            (&CommandCall::McpList, "mcp_list"),
            (&CommandCall::PluginList, "plugin_list"),
            (&CommandCall::UserList, "user_list"),
            (&CommandCall::SpaceSettings, "space_settings"),
            (&CommandCall::SpaceInfo, "space_info"),
            (&CommandCall::FeatureFlags, "feature_flags"),
        ];
        for (command, expected) in unit_results {
            assert_eq!(declared_result(command), expected);
        }

        let names = commands();
        let unique: BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(unique.len(), names.len(), "a command is named twice");
        for name in names {
            // A name the decoder does not know fails with "unknown variant";
            // every other failure is a missing or wrong argument and still
            // proves the tag is real.
            if let Err(error) = serde_json::from_value::<neha::surface::CommandCall>(
                json!({"name": name, "args": {}}),
            ) {
                assert!(
                    !error.to_string().contains("unknown variant"),
                    "{name} is not a command: {error}"
                );
            }
        }
    }

    #[test]
    fn a_notification_list_keeps_its_nested_scope_and_mute() {
        let answer = NotificationListResult {
            mutes: vec![NotificationMuteEntry {
                scope: neha::record::NotificationScope::Space,
                muted: true,
            }],
        };
        assert_eq!(
            serde_json::to_value(answer).unwrap(),
            json!({"mutes": [{"scope": {"kind": "space"}, "muted": true}]})
        );
    }

    #[test]
    fn a_vault_entry_with_no_delivery_spells_its_use_as_null() {
        let answer = VaultList {
            entries: vec![VaultEntry {
                entry: Id::new(),
                kind: VaultKind::Secret,
                name: "key".to_owned(),
                label: "Key".to_owned(),
                hint: "Use it".to_owned(),
                bots: VaultBots::All,
                template: None,
                schema: None,
                values: BTreeMap::new(),
                variables: Vec::new(),
                ephemeral_run: None,
                readable: true,
                last_used: None,
                owner: Id::new(),
            }],
            requests: Vec::new(),
        };
        let value = serde_json::to_value(answer).unwrap();
        assert_eq!(value["entries"][0]["last_used"], json!(null));
        assert_eq!(value["entries"][0]["kind"], json!("secret"));
    }

    #[test]
    fn a_space_settings_answer_omits_optional_fields_it_does_not_know() {
        let answer = SpaceSettings {
            welcome_bot: true,
            standing_work_paused: false,
            allow_personal_providers: true,
            default_thinking: None,
            default_thinking_preference: None,
            hosted: true,
            your_spaces_url: None,
            space_name: Some("Home".to_owned()),
            space_id: None,
            solo_local: None,
        };
        let value = serde_json::to_value(answer).unwrap();
        assert_eq!(
            value,
            json!({
                "welcome_bot": true,
                "standing_work_paused": false,
                "allow_personal_providers": true,
                "default_thinking": null,
                "default_thinking_preference": null,
                "hosted": true,
                "your_spaces_url": null,
                "space_name": "Home",
            })
        );
    }

    #[test]
    fn a_preference_list_answer_from_before_review_models_decodes_and_names_sources() {
        let answer: PreferenceListResult = serde_json::from_value(json!({
            "in_flight_mode": "steer",
            "approval_mode": "standard",
            "auto_review_available": false,
        }))
        .expect("an older answer decodes");
        assert_eq!(answer.review_model_configured, None);
        assert_eq!(answer.review_model_effective, None);
        assert!(answer.approval_exceptions.is_empty());

        for (source, wire) in [
            (ReviewModelSource::Space, "space"),
            (ReviewModelSource::Config, "config"),
            (ReviewModelSource::Default, "default"),
            (ReviewModelSource::Personal, "personal"),
        ] {
            assert_eq!(serde_json::to_value(source).unwrap(), json!(wire));
            assert_eq!(
                serde_json::from_value::<ReviewModelSource>(json!(wire)).unwrap(),
                source
            );
        }
    }

    #[test]
    fn an_mcp_connection_reason_keeps_its_closed_codes() {
        for (wire, expected) in [
            ("auth_required", McpConnectionReason::AuthRequired),
            ("unreachable", McpConnectionReason::Unreachable),
            ("failed", McpConnectionReason::Failed),
            // A broken stdio package explains itself; the typed client reads
            // that explanation as the generic failure.
            (
                "the MCP server's command is not on this machine's PATH",
                McpConnectionReason::Failed,
            ),
        ] {
            let reason: McpConnectionReason =
                serde_json::from_value(json!(wire)).expect("a reason reply");
            assert_eq!(reason, expected, "{wire}");
        }
    }

    #[test]
    fn an_oauth_info_answer_from_before_client_metadata_documents_reads_the_capability_as_false() {
        let answer: McpOAuthInfoResult = serde_json::from_value(json!({
            "server": Id::new(),
            "url": "https://mcp.example.com/mcp",
            "issuer": "https://auth.example.com",
            "redirect_uri": "https://space.example/api/mcp/signin/key/callback",
            "registration_supported": false,
            "scopes_supported": ["read"],
            "sign_in_ready": false,
            "reason": "client_required",
        }))
        .expect("an answer that predates the additive field");
        assert!(!answer.client_id_metadata_document_supported);
        let wire = serde_json::to_value(&answer).unwrap();
        assert!(
            wire.get("client_id_metadata_document_supported").is_none(),
            "the false default is omitted from a serialized answer"
        );
    }

    #[test]
    fn a_bounded_run_action_omits_the_fields_the_bound_dropped() {
        let action = RunShowAction {
            id: Id::new(),
            step: 2,
            tool: "shell".to_owned(),
            arguments: Some(json!({"command": "true"})),
            server: None,
            computer: None,
            skill: None,
            script: None,
            script_sha256: None,
            status: neha::record::ActionStatus::Succeeded,
            summary: None,
            result_hint: None,
            output: Some("ok".to_owned()),
            truncated: true,
            omitted_bytes: None,
            error: None,
            image: None,
        };
        let value = serde_json::to_value(action).unwrap();
        assert_eq!(value["status"], json!("succeeded"));
        assert_eq!(value["truncated"], json!(true));
        assert_eq!(value["arguments"], json!({"command": "true"}));
        assert!(value.get("omitted_bytes").is_none());
    }

    #[test]
    fn an_mcp_add_of_a_stdio_server_reads_its_null_address() {
        let server = Id::new();
        let by = Id::new();
        let answer: McpAddResult = serde_json::from_value(json!({
            "server": server,
            "name": "local",
            "url": null,
            "scope": "space",
            "user": by,
            "by": by,
            "connected": true,
        }))
        .expect("a stdio server's answer has no address to name");
        let McpAddResult::Server { url, connected, .. } = &answer else {
            panic!("a registered server must not read as a probe");
        };
        assert_eq!(*url, None);
        assert!(*connected);
        // The wire keeps the key, so a typed round trip keeps the null too:
        // a stdio server is not the same as an answer that omitted the field.
        assert_eq!(serde_json::to_value(&answer).unwrap()["url"], json!(null));

        // A probe answer carries no server fields and still reads as a probe.
        let probe: McpAddResult = serde_json::from_value(json!({
            "connected": false,
            "reason": "auth_required",
        }))
        .expect("a probe answer");
        assert!(matches!(
            probe,
            McpAddResult::Probe {
                connected: false,
                ..
            }
        ));
    }

    #[test]
    fn a_vault_decline_reads_the_expired_answer_as_expired() {
        let request = Id::new();
        let run = Id::new();
        let user = Id::new();
        let expired: VaultDeclineResult = serde_json::from_value(json!({
            "request": request,
            "run": run,
            "user": user,
            "status": "expired",
        }))
        .expect("the expired answer fits its variant");
        assert!(matches!(
            expired,
            VaultDeclineResult::Expired {
                status: VaultExpiredStatus::Expired,
                ..
            }
        ));

        // A decline carries no status, and an explicit null is still a decline:
        // only the required expiry marker selects the expired variant.
        for declined in [
            json!({"request": request, "run": run, "user": user}),
            json!({"request": request, "run": run, "user": user, "status": null}),
        ] {
            let answer: VaultDeclineResult =
                serde_json::from_value(declined).expect("a declined answer");
            assert!(matches!(
                answer,
                VaultDeclineResult::Declined { status: None, .. }
            ));
        }
    }

    #[test]
    fn a_replayed_provider_refresh_answer_without_its_source_reads() {
        let provider = Id::new();
        let replay: ProviderRefreshResult = serde_json::from_value(json!({
            "provider": provider,
            "models": [],
            "default_model": null,
        }))
        .expect("a refresh recorded before the source field still reads");
        assert_eq!(replay.provider, provider);
        assert_eq!(replay.refreshed_from, None);
        // An answer that does not know the source says so by omission, exactly
        // as the replay wire does.
        assert!(
            serde_json::to_value(&replay)
                .unwrap()
                .get("refreshed_from")
                .is_none()
        );

        let fresh: ProviderRefreshResult = serde_json::from_value(json!({
            "provider": provider,
            "models": [],
            "default_model": null,
            "refreshed_from": "endpoint",
        }))
        .expect("a refresh names where its data came from");
        assert_eq!(fresh.refreshed_from.as_deref(), Some("endpoint"));
    }

    #[test]
    fn a_replayed_rule_add_keeps_the_recorded_rules_extra_fields() {
        let rule = Id::new();
        let bot = Id::new();
        let user = Id::new();
        let computer = Id::new();
        // The duplicate-rule path replays the whole recorded rule, which
        // states fields a fresh answer does not.
        let answer: RuleAddResult = serde_json::from_value(json!({
            "rule": rule,
            "bot": bot,
            "user": user,
            "effect": "allow",
            "tool": "screen_act",
            "command_prefix": null,
            "path_prefix": null,
            "screen": true,
            "app_computer": computer,
            "seq": "12",
        }))
        .expect("the replayed rule reads");
        let value = serde_json::to_value(&answer).unwrap();
        assert_eq!(value["screen"], json!(true));
        assert_eq!(value["app_computer"], json!(computer));
        assert_eq!(value["seq"], json!("12"));

        // A freshly added rule does not state those replay-only fields, and
        // they stay absent from its JSON.
        let fresh: RuleAddResult = serde_json::from_value(json!({
            "rule": rule,
            "bot": bot,
            "user": user,
            "effect": "ask",
            "tool": "shell",
            "command_prefix": null,
            "path_prefix": null,
            "skill": null,
            "skill_name": null,
            "script": null,
            "server": null,
            "server_name": null,
        }))
        .expect("a fresh rule add reads");
        assert_eq!(fresh.screen, None);
        assert_eq!(fresh.app_computer, None);
        assert_eq!(fresh.seq, None);
        let value = serde_json::to_value(&fresh).unwrap();
        assert!(value.get("screen").is_none());
        assert!(value.get("app_computer").is_none());
        assert!(value.get("seq").is_none());
    }

    #[test]
    fn a_bot_delete_result_declares_the_boards_it_replayed() {
        let (bot, user, board) = (Id::new(), Id::new(), Id::new());
        let wire = json!({
            "bot": bot,
            "deleted": true,
            "user": user,
            "boards": [board],
        });
        let answer: BotDeleteResult =
            serde_json::from_value(wire.clone()).expect("the recorded Boards read");
        assert_eq!(answer.boards, Some(vec![board]));
        validate_declared("bot_delete", &wire);
        // A record from before the field existed still replays.
        let old = json!({"bot": bot, "deleted": true, "user": user});
        let answer: BotDeleteResult = serde_json::from_value(old).expect("an older answer reads");
        assert_eq!(answer.boards, None);
    }

    #[test]
    fn a_bot_template_result_reads_its_recorded_wire_shape() {
        let scan = TemplateSecretHit {
            path: "description".to_owned(),
            severity: neha::template::TemplateSecretSeverity::SoftWarning,
            rule: neha::template::TemplateSecretRule::Email,
            snippet: "mail a@b.co".to_owned(),
        };
        let file = "a".repeat(64);
        let plugin = BotTemplatePluginStatus {
            plugin_id: "office".to_owned(),
            name: "Office".to_owned(),
            reason: "Spreadsheets.".to_owned(),
            state: BotTemplatePluginState::Installed,
            installed_plugin: None,
            can_install: true,
        };
        let summary = BotTemplateSummary {
            name: "Cart".to_owned(),
            description: "A shopping assistant.".to_owned(),
            picture: None,
            guidelines: 2,
            starter_prompts: 3,
            skills: 1,
            skill_scripts: 1,
            plugins: 1,
            setup_notes: 0,
            soft_warnings: 1,
        };
        let preview = BotTemplatePreviewResult {
            file: file.clone(),
            size: 512,
            template: summary,
            plugins: vec![plugin],
            can_install_plugins: false,
            skills_instructions_only: true,
            warnings: vec![scan.clone()],
            hard_blocked: false,
        };
        validate_declared(
            "bot_template_preview",
            &serde_json::to_value(&preview).unwrap(),
        );
        assert_eq!(
            result_type("bot_template_preview"),
            Some(std::any::type_name::<BotTemplatePreviewResult>())
        );
        let export = BotTemplateExportResult {
            file: file.clone(),
            file_name: "Cart.neha-bot".to_owned(),
            name: "Cart".to_owned(),
            size: 512,
            warnings: vec![scan.clone()],
        };
        validate_declared(
            "bot_template_export",
            &serde_json::to_value(&export).unwrap(),
        );
        assert_eq!(
            result_type("bot_template_export"),
            Some(std::any::type_name::<BotTemplateExportResult>())
        );
        let import = BotTemplateImportResult {
            bot: Id::new(),
            chat: Id::new(),
            computer: Id::new(),
            name: "Cart".to_owned(),
            warnings: vec![scan],
            enabled_plugins: vec!["office".to_owned()],
            skipped_plugins: vec!["unknown".to_owned()],
        };
        validate_declared(
            "bot_template_import",
            &serde_json::to_value(&import).unwrap(),
        );
        assert_eq!(
            result_type("bot_template_import"),
            Some(std::any::type_name::<BotTemplateImportResult>())
        );
        let publish = BotTemplatePublishResult { bot: Id::new() };
        validate_declared(
            "bot_template_publish",
            &serde_json::to_value(&publish).unwrap(),
        );
        assert_eq!(
            result_type("bot_template_publish"),
            Some(std::any::type_name::<BotTemplatePublishResult>())
        );
        let status_bot = Id::new();
        let status = BotTemplateStatusResult {
            bot: status_bot,
            url: Some("https://pages.example.com/t/link".to_owned()),
            published_at: Some(Timestamp::from_microseconds(1_000).unwrap()),
            updated_at: Some(Timestamp::from_microseconds(2_000).unwrap()),
            revoked_at: None,
            snapshot: Some(file.clone()),
        };
        let status_json = serde_json::to_value(&status).unwrap();
        assert!(status_json.get("revoked_at").is_none());
        validate_declared("bot_template_status", &status_json);
        assert_eq!(
            result_type("bot_template_status"),
            Some(std::any::type_name::<BotTemplateStatusResult>())
        );
        let never_published = BotTemplateStatusResult {
            bot: status_bot,
            url: None,
            published_at: None,
            updated_at: None,
            revoked_at: None,
            snapshot: None,
        };
        assert_eq!(
            serde_json::to_value(&never_published).unwrap(),
            json!({"bot": status_bot})
        );
        validate_declared(
            "bot_template_status",
            &serde_json::to_value(&never_published).unwrap(),
        );
        let revoke = BotTemplateRevokeResult {
            bot: Id::new(),
            revoked: true,
        };
        validate_declared(
            "bot_template_revoke",
            &serde_json::to_value(&revoke).unwrap(),
        );
        assert_eq!(
            result_type("bot_template_revoke"),
            Some(std::any::type_name::<BotTemplateRevokeResult>())
        );
        // The plugin state's wire spelling is stable and the installed plugin
        // is omitted when the Space has none.
        assert_eq!(
            serde_json::to_value(BotTemplatePluginState::Installed).unwrap(),
            serde_json::json!("installed")
        );
        assert_eq!(
            serde_json::to_value(BotTemplatePluginState::Available).unwrap(),
            serde_json::json!("available")
        );
        assert_eq!(
            serde_json::to_value(BotTemplatePluginState::Unknown).unwrap(),
            serde_json::json!("unknown")
        );
    }
}
