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

mod bots;
mod collaboration;
mod mcp;
mod providers;
mod review;
mod runs;
mod runtime;
mod space;

pub use bots::{
    BotCreateResult, BotCreatedView, BotDeleteResult, BotListEntry, BotMoveResult,
    BotSharingResult, BotShowResult, BotTempChatRevokeResult, BotTempChatStatusResult,
    BotTemplateExportResult, BotTemplateImportResult, BotTemplatePluginState,
    BotTemplatePluginStatus, BotTemplatePreviewResult, BotTemplatePublishResult,
    BotTemplateRevokeResult, BotTemplateStatusResult, BotUpdateResult, ChatIdentity, MemoryEntry,
    MemoryListResult, MemoryRemoveResult, MemorySaveResult,
};
pub use collaboration::{
    BoardFileDeleteResult, BoardLibraryResult, BoardResult, BotBoardReadResult, BotCanvas,
    BotContainerKind, BotTaskListResult, BotTaskReadResult, BotTaskView, BotThreadListResult,
    BotThreadReadResult, BotThreadSummary, ChatOpenResult, GroupArchiveResult,
    GroupBotSubscribeResult, GroupCanvasSaveResult, GroupCreateResult, GroupDeleteResult,
    GroupGrantRevokeResult, GroupGrantSetResult, GroupLeaveResult, GroupMemberResult,
    GroupUpdateResult, LibraryPinSetResult, PageDeleteResult, PageWriteResult,
    TaskArchiveCompletedResult, TaskArchiveResult, TaskArchiveSkip, TaskCreateResult,
    TaskPromoteResult, TaskStateResult, TaskUpdateResult, ThreadArchiveResult, WorkPlanClearResult,
};
pub use mcp::{
    BotMcpCredentialResult, BotMcpResult, McpAddResult, McpAppAuthStatus, McpAppCallResult,
    McpAppConfirmationStatus, McpAppOkStatus, McpAppResourceContents, McpAppResourceResult,
    McpConnectResult, McpConnectionReason, McpCredentialKind, McpDisconnectResult,
    McpOAuthClientResult, McpOAuthInfoReason, McpOAuthInfoResult, McpRemoveResult,
    McpResourceContent, McpServer, McpSignInStartResult, McpSignInState, McpSignInStatusResult,
    McpTool, McpToolsResult,
};
pub use neha::ssh::SshProbeResult;
pub use neha::surface::{McpOAuthClientSource, McpOAuthClientView};
pub use providers::{
    CatalogModelMatch, CatalogPreview, CatalogVendor, ModelDefaultResult, ModelSetEnabledResult,
    PreviewModel, ProviderEditResult, ProviderKeyResult, ProviderModelsUpdatedResult,
    ProviderPreviewResult, ProviderRefreshResult, ProviderTestResult, ProviderTestStatus,
    ProviderWriteResult, RecordedModel,
};
pub use review::{
    ApprovalCard, ApprovalCardFull, ApprovalDecisionResult, ApprovalDecisionStatus,
    ApprovalScopeDisplay, AttentionConversationKind, AttentionItem, AttentionKind,
    AttentionListResult, BoardTaskOutcome, ChatNextPromptCancelResult, ChatNextPromptResult,
    ChatSuggestionsResult, ControlDecision, ControlDecisionStatus, ControlReleaseResult,
    DigestAckResult, DigestSnapshotResult, DigestSummarySource, OutcomeFile, OutcomePage,
    QuestionDecideResult, QuestionDecideStatus, Rule, RuleAddResult, RuleRemoveResult,
    SummonAttentionItem, SummonDismissResult, TaskRequestAttentionItem, TaskRequestKind,
};
pub use runs::{
    MessagePage, RunShowAction, RunShowResult, RunStopResult, RunStopStatus, SubagentListItem,
    SubagentListResult, SubagentShowResult, SubagentStopResult,
};
pub use runtime::{
    BotSkillResult, ComputerAdminBot, ComputerAdminInventory, ComputerAdminRow, ComputerCapability,
    ComputerDeleteResult, ComputerGrantResult, ComputerMachineResult, ComputerMcpConfigResult,
    ComputerMcpTestResult, ComputerMcpTestTool, ComputerPermissionRequestResult,
    ComputerResetResult, InstalledPlugin, InstalledPluginServer, InstalledPluginSkill,
    PluginEnabledResult, PluginInstallResult, PluginInstallServer, PluginInstallSkill,
    PluginRemoveResult, Skill, SkillAddResult, SkillDetail, SkillDetailScript,
    SkillDraftConfirmResult, SkillDraftDismissResult, SkillDraftScriptView, SkillDraftView,
    SkillRemoveResult, SkillSaveUndoResult, SkillUpdateSummary, VaultDeclineResult, VaultEntry,
    VaultEntryResult, VaultExpiredStatus, VaultList, VaultRequest, VaultSubmitResult, VaultUse,
};
pub use space::{
    ApprovalExceptionsResult, AutomationCreateResult, AutomationFireResult, AutomationRemoveResult,
    AutomationRunResult, AutomationUpdateResult, AutomationWebhookSecretResult,
    ConversationReadState, EffectiveReviewModel, FeatureFlagDetailView, FeatureFlagsResult,
    LabFlagView, LabsSetResult, NotificationListResult, NotificationMuteEntry,
    NotificationMuteResult, PreferenceApprovalModeSetResult, PreferenceListResult,
    PreferenceSetResult, PresenceReportResult, ReadMarkAllThreadsResult, ReadMarkResult,
    ReadStateListResult, RelevantPreview, ReviewModelSource, SpaceConcurrencyUsage,
    SpaceInfoComputers, SpaceInfoResult, SpaceInfoSsh, SpaceLimitEntry, SpaceLimitSource,
    SpaceLimitsUpdateResult, SpaceLimitsView, SpaceQuotasUpdateResult, SpaceReviewModelSetResult,
    SpaceSettings, SpaceUpdateResult, ThreadReadWatermark, UnreadThreadSummary, UserRoleResult,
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
            "web_search_get" => ::neha::surface::WebSearchSettingsView,
            "web_search_test" => ::neha::surface::WebSearchTestResult,
            "space_web_search_set" => ::neha::surface::WebSearchSettingsView,
            "personal_web_search_set" => ::neha::surface::WebSearchSettingsView,
            "presence_report" => $crate::responses::PresenceReportResult,
            "read_state_list" => $crate::responses::ReadStateListResult,
            "read_mark" => $crate::responses::ReadMarkResult,
            "read_mark_unread" => $crate::responses::ReadMarkResult,
            "read_mark_all_threads" => $crate::responses::ReadMarkAllThreadsResult,
            "automation_list" => ::std::vec::Vec<$crate::state::AutomationView>,
            "automation_create" => $crate::responses::AutomationCreateResult,
            "automation_update" => $crate::responses::AutomationUpdateResult,
            "automation_remove" => $crate::responses::AutomationRemoveResult,
            "automation_run" => $crate::responses::AutomationRunResult,
            "automation_history" => ::std::vec::Vec<$crate::state::AutomationFireView>,
            "automation_webhook_secret_generate" => $crate::responses::AutomationWebhookSecretResult,
            "automation_webhook_test" => $crate::responses::AutomationFireResult,
            "automation_fire" => $crate::responses::AutomationFireResult,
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
            "computer_set_update_policy" => $crate::state::ComputerView,
            "computer_apply_update" => $crate::state::ComputerView,
            "computer_execution_policy_set" => $crate::state::ComputerView,
            "computer_app_grant_revoke" => $crate::state::ComputerView,
            "computer_app_foreground_policy_set" => $crate::state::ComputerView,
            "computer_permission_request" => $crate::responses::ComputerPermissionRequestResult,
            "computer_mcp_config_get" => $crate::responses::ComputerMcpConfigResult,
            "computer_mcp_config_set" => $crate::responses::ComputerMcpConfigResult,
            "computer_mcp_test" => $crate::responses::ComputerMcpTestResult,
            "computer_rename" => $crate::state::ComputerView,
            "computer_reset" => $crate::responses::ComputerResetResult,
            "computer_revoke" => $crate::state::ComputerView,
            "computer_grant_add" => $crate::responses::ComputerGrantResult,
            "computer_grant_remove" => $crate::responses::ComputerGrantResult,
            "computer_capabilities" => $crate::responses::ComputerCapability,
            "background_process_list" => ::neha::surface::BackgroundProcessListResult,
            "background_process_inspect" => ::neha::surface::BackgroundProcessSnapshot,
            "background_process_stop" => ::neha::surface::BackgroundProcessStopResult,
            "deferred_wake_list" => ::neha::surface::DeferredWakeListResult,
            "deferred_wake_cancel" => ::neha::surface::DeferredWakeCancelResult,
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
            "bot_temp_chat_create" => $crate::responses::BotTempChatStatusResult,
            "bot_temp_chat_status" => $crate::responses::BotTempChatStatusResult,
            "bot_temp_chat_revoke" => $crate::responses::BotTempChatRevokeResult,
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
            "thread_archive" => $crate::responses::ThreadArchiveResult,
            "work_plan_clear" => $crate::responses::WorkPlanClearResult,
            "group_member_add" => $crate::responses::GroupMemberResult,
            "group_member_remove" => $crate::responses::GroupMemberResult,
            "group_leave" => $crate::responses::GroupLeaveResult,
            "group_archive" => $crate::responses::GroupArchiveResult,
            "group_delete" => $crate::responses::GroupDeleteResult,
            "task_create" => $crate::responses::TaskCreateResult,
            "task_promote" => $crate::responses::TaskPromoteResult,
            "task_update" => $crate::responses::TaskUpdateResult,
            "task_set_state" => $crate::responses::TaskStateResult,
            "task_list" => ::std::vec::Vec<$crate::state::TaskView>,
            "task_show" => $crate::state::TaskView,
            "task_status_refresh" => ::neha::surface::TaskStatusRefreshResult,
            "task_cancel" => $crate::responses::TaskStateResult,
            "task_reopen" => $crate::responses::TaskStateResult,
            "task_complete" => $crate::responses::TaskStateResult,
            "task_archive" => $crate::responses::TaskArchiveResult,
            "task_archive_completed" => $crate::responses::TaskArchiveCompletedResult,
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
            "entity_resolve" => ::neha::surface::EntityResolveResult,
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
            "run_usage" => ::neha::surface::RunUsageResult,
            "run_context" => ::neha::surface::RunContextResult,
            "run_stop" => $crate::responses::RunStopResult,
            "run_list" => ::neha::surface::RunListResult,
            "bot_active_runs" => ::neha::surface::BotActiveRunsResult,
            "run_trace" => ::neha::surface::RunTraceResult,
            "run_item_detail" => ::neha::surface::RunItemDetailResult,
            "subagent_list" => $crate::responses::SubagentListResult,
            "subagent_show" => $crate::responses::SubagentShowResult,
            "subagent_stop" => $crate::responses::SubagentStopResult,
            "attention_list" => $crate::responses::AttentionListResult,
            "summon_dismiss" => $crate::responses::SummonDismissResult,
            "chat_suggestions" => $crate::responses::ChatSuggestionsResult,
            "chat_next_prompt" => $crate::responses::ChatNextPromptResult,
            "chat_next_prompt_cancel" => $crate::responses::ChatNextPromptCancelResult,
            "digest_snapshot" => $crate::responses::DigestSnapshotResult,
            "digest_ack" => $crate::responses::DigestAckResult,
            "approval_list" => ::std::vec::Vec<$crate::responses::ApprovalCard>,
            "approval_decide" => $crate::responses::ApprovalDecisionResult,
            "question_decide" => $crate::responses::QuestionDecideResult,
            "question_list" => ::std::vec::Vec<$crate::state::QuestionView>,
            "control_decide" => $crate::responses::ControlDecision,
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
            "skill_draft_confirm" => $crate::responses::SkillDraftConfirmResult,
            "skill_draft_dismiss" => $crate::responses::SkillDraftDismissResult,
            "skill_draft_show" => $crate::responses::SkillDraftView,
            "skill_save_undo" => $crate::responses::SkillSaveUndoResult,
            "mcp_add" => $crate::responses::McpAddResult,
            "mcp_preview_url" => $crate::plugins::McpUrlPreviewView,
            "mcp_list" => ::std::vec::Vec<$crate::responses::McpServer>,
            "mcp_tools" => $crate::responses::McpToolsResult,
            "mcp_app_call" => $crate::responses::McpAppCallResult,
            "mcp_app_resource" => $crate::responses::McpAppResourceResult,
            "mcp_remove" => $crate::responses::McpRemoveResult,
            "mcp_connect" => $crate::responses::McpConnectResult,
            "mcp_disconnect" => $crate::responses::McpDisconnectResult,
            "mcp_sign_in_start" => $crate::responses::McpSignInStartResult,
            "mcp_sign_in_status" => $crate::responses::McpSignInStatusResult,
            "mcp_sign_in_finish" => $crate::responses::McpSignInStatusResult,
            "mcp_oauth_client_set" => $crate::responses::McpOAuthClientResult,
            "mcp_oauth_client_clear" => $crate::responses::McpOAuthClientResult,
            "mcp_oauth_info" => $crate::responses::McpOAuthInfoResult,
            "bot_mcp_enable" => $crate::responses::BotMcpResult,
            "bot_mcp_disable" => $crate::responses::BotMcpResult,
            "bot_mcp_credential_set" => $crate::responses::BotMcpCredentialResult,
            "bot_mcp_credential_clear" => $crate::responses::BotMcpCredentialResult,
            "plugin_install_pinned" => $crate::responses::PluginInstallResult,
            "plugin_detail" => $crate::plugins::PluginView,
            "plugin_preview" => $crate::plugins::PluginView,
            "plugin_browse" => $crate::plugins::PluginBrowseView,
            "plugin_preview_index" => $crate::plugins::PluginView,
            "plugin_install_index" => $crate::responses::PluginInstallResult,
            "plugin_preview_url" => $crate::plugins::UrlPreviewView,
            "plugin_install_url" => $crate::responses::PluginInstallResult,
            "public_directory_search" => $crate::plugins::DirectorySearchView,
            "plugin_list" => ::std::vec::Vec<$crate::responses::InstalledPlugin>,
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
            "space_limits_update" => $crate::responses::SpaceLimitsUpdateResult,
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

#[cfg(test)]
mod tests;
