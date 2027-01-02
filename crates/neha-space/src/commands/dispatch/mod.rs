//! The command domains and the one place a [`CommandCall`] is routed to
//! its dispatcher.
//!
//! [`RouteCommand::route`] is the single exhaustive classification of every
//! command variant into one of the seventeen domains; each domain's
//! dispatcher module owns the arms that hand its variants to handlers. The
//! orchestration root ([`crate::commands`]) keeps admission, the
//! post-dispatch edges, and nothing else, so the routing table and the
//! domain boundaries are reviewable in one file.

mod accounts;
mod approvals;
mod attention;
mod automation;
mod board;
mod bots;
mod chats;
mod computers;
mod mcp;
mod memory;
mod page;
mod plugins;
mod preferences;
mod providers;
mod runs;
mod skill;
mod vault;

use neha::id::Id;
use neha::surface::CommandCall;

use super::{Account, ApiError, CommandContext, Outcome};

/// The domain one [`CommandCall`] belongs to, carrying the call itself.
///
/// A small classification, not a result enum: every dispatcher returns
/// [`Outcome`], and a variant of another domain never reaches a dispatcher.
pub(crate) enum Routed {
    /// Space settings, feature flags, web search, Users, and quotas.
    Accounts(CommandCall),
    /// Notification mutes, preferences, presence, and read state.
    Preferences(CommandCall),
    /// Approval decisions and exceptions, Questions, control handoffs, and Rules.
    Approvals(CommandCall),
    /// Bots, Bot templates, and temporary Bot chat links.
    Bots(CommandCall),
    /// Chats, Conversations, Groups, Files, search, and Messages.
    Chats(CommandCall),
    /// Boards and their Tasks.
    Board(CommandCall),
    /// Pages, the Library, and public links.
    Page(CommandCall),
    /// Computers and their background processes.
    Computers(CommandCall),
    /// Providers, the Model catalog, and Models.
    Providers(CommandCall),
    /// MCP servers, apps, tools, OAuth, and Bot MCP grants.
    Mcp(CommandCall),
    /// Skills, Bot Skills, and Skill drafts.
    Skill(CommandCall),
    /// Plugins and the public directory.
    Plugins(CommandCall),
    /// Attention list, Chat suggestions, and Digest.
    Attention(CommandCall),
    /// Runs and Subagents.
    Runs(CommandCall),
    /// Automations.
    Automation(CommandCall),
    /// Memory entries.
    Memory(CommandCall),
    /// Vault entries and requests.
    Vault(CommandCall),
}

/// Classifies one command into its domain.
///
/// Exhaustive over [`CommandCall`], so a new variant fails to compile until
/// it names its domain in [`RouteCommand::route`].
pub(crate) trait RouteCommand {
    /// The domain the command belongs to.
    fn route(self) -> Routed;
}

impl RouteCommand for CommandCall {
    fn route(self) -> Routed {
        match self {
            CommandCall::WebSearchGet
            | CommandCall::WebSearchTest { .. }
            | CommandCall::SpaceWebSearchSet { .. }
            | CommandCall::PersonalWebSearchSet { .. }
            | CommandCall::SpaceSettings
            | CommandCall::SpaceInfo
            | CommandCall::FeatureFlags
            | CommandCall::LabsSet(_)
            | CommandCall::SpaceUpdate { .. }
            | CommandCall::SpaceQuotasUpdate { .. }
            | CommandCall::SpaceLimitsUpdate(_)
            | CommandCall::UserList
            | CommandCall::UserSetRole { .. }
            | CommandCall::UserTransfer { .. }
            | CommandCall::UsageSummary(_)
            | CommandCall::QuotaStatus
            | CommandCall::SpaceQuotaGet
            | CommandCall::SpaceQuotaDefaultSet(_)
            | CommandCall::SpaceQuotaMemberSet(_) => Routed::Accounts(self),
            CommandCall::NotificationList
            | CommandCall::NotificationMute { .. }
            | CommandCall::PreferenceList
            | CommandCall::PreferenceSet { .. }
            | CommandCall::PreferenceApprovalModeSet { .. }
            | CommandCall::SpaceReviewModelSet { .. }
            | CommandCall::PresenceReport { .. }
            | CommandCall::ReadStateList
            | CommandCall::ReadMark { .. }
            | CommandCall::ReadMarkUnread { .. }
            | CommandCall::ReadMarkAllThreads { .. } => Routed::Preferences(self),
            CommandCall::ApprovalExceptionAdd { .. }
            | CommandCall::ApprovalExceptionRemove { .. }
            | CommandCall::ApprovalExceptionToggle { .. }
            | CommandCall::ApprovalList { .. }
            | CommandCall::ApprovalDecide { .. }
            | CommandCall::QuestionDecide { .. }
            | CommandCall::QuestionList { .. }
            | CommandCall::ControlDecide { .. }
            | CommandCall::ControlRelease { .. }
            | CommandCall::RuleList { .. }
            | CommandCall::RuleAdd { .. }
            | CommandCall::RuleRemove { .. } => Routed::Approvals(self),
            CommandCall::BotCreate(_)
            | CommandCall::BotMove { .. }
            | CommandCall::BotUpdate(_)
            | CommandCall::BotSharing(_)
            | CommandCall::BotDelete { .. }
            | CommandCall::BotList
            | CommandCall::BotShow { .. }
            | CommandCall::BotTemplateExport(_)
            | CommandCall::BotTemplatePreview(_)
            | CommandCall::BotTemplateImport(_)
            | CommandCall::BotTemplatePublish(_)
            | CommandCall::BotTemplateStatus(_)
            | CommandCall::BotTemplateRevoke(_)
            | CommandCall::BotTempChatCreate(_)
            | CommandCall::BotTempChatStatus(_)
            | CommandCall::BotTempChatRevoke(_) => Routed::Bots(self),
            CommandCall::ChatList
            | CommandCall::ConversationList
            | CommandCall::GroupCreate(_)
            | CommandCall::GroupUpdate(_)
            | CommandCall::GroupList
            | CommandCall::GroupShow { .. }
            | CommandCall::GroupGrantSet { .. }
            | CommandCall::GroupGrantRevoke { .. }
            | CommandCall::GroupBotSubscribe { .. }
            | CommandCall::GroupThreadsList { .. }
            | CommandCall::GroupMemberAdd { .. }
            | CommandCall::GroupMemberRemove { .. }
            | CommandCall::GroupLeave { .. }
            | CommandCall::GroupDelete { .. }
            | CommandCall::GroupArchive { .. }
            | CommandCall::GroupCanvasSave { .. }
            | CommandCall::WorkPlanClear { .. }
            | CommandCall::ChatOpen { .. }
            | CommandCall::EntityResolve(_)
            | CommandCall::FileList { .. }
            | CommandCall::ChatRead { .. }
            | CommandCall::ConversationRead { .. }
            | CommandCall::TaskStatusRefresh { .. }
            | CommandCall::Search(_)
            | CommandCall::MessageSend(_) => Routed::Chats(self),
            CommandCall::TaskCreate { .. }
            | CommandCall::TaskPromote { .. }
            | CommandCall::TaskUpdate { .. }
            | CommandCall::TaskSetState { .. }
            | CommandCall::TaskList { .. }
            | CommandCall::TaskShow { .. }
            | CommandCall::TaskCancel { .. }
            | CommandCall::TaskReopen { .. }
            | CommandCall::TaskComplete { .. }
            | CommandCall::ThreadArchive { .. }
            | CommandCall::TaskArchive { .. }
            | CommandCall::TaskArchiveCompleted { .. }
            | CommandCall::BoardCreate { .. }
            | CommandCall::BoardGrantSet { .. }
            | CommandCall::BoardGrantRevoke { .. }
            | CommandCall::BoardArchive { .. }
            | CommandCall::BoardCanvasSave { .. }
            | CommandCall::BoardLibrary { .. }
            | CommandCall::BoardFileDelete { .. }
            | CommandCall::BoardUpdate { .. }
            | CommandCall::BoardDelete { .. }
            | CommandCall::BoardList { .. }
            | CommandCall::BoardShow { .. } => Routed::Board(self),
            CommandCall::PageShow { .. }
            | CommandCall::PageLibrary { .. }
            | CommandCall::PageRename { .. }
            | CommandCall::PageSharing { .. }
            | CommandCall::PageDelete { .. }
            | CommandCall::PagePublicLinkEnable { .. }
            | CommandCall::PagePublicLinkRevoke { .. }
            | CommandCall::LibraryPinSet { .. } => Routed::Page(self),
            CommandCall::ComputerAdd { .. }
            | CommandCall::ComputerList
            | CommandCall::BackgroundProcessList(_)
            | CommandCall::BackgroundProcessInspect(_)
            | CommandCall::BackgroundProcessStop(_)
            | CommandCall::DeferredWakeList(_)
            | CommandCall::DeferredWakeCancel(_)
            | CommandCall::ComputerCreate(_)
            | CommandCall::ComputerUpdate(_)
            | CommandCall::ComputerExecutionPolicySet { .. }
            | CommandCall::ComputerAppGrantRevoke { .. }
            | CommandCall::ComputerAppForegroundPolicySet { .. }
            | CommandCall::ComputerSetUpdatePolicy { .. }
            | CommandCall::ComputerApplyUpdate { .. }
            | CommandCall::ComputerPermissionRequest { .. }
            | CommandCall::ComputerMcpConfigGet { .. }
            | CommandCall::ComputerMcpConfigSet { .. }
            | CommandCall::ComputerMcpTest { .. }
            | CommandCall::ComputerRename { .. }
            | CommandCall::ComputerReset { .. }
            | CommandCall::ComputerRevoke { .. }
            | CommandCall::ComputerGrantAdd { .. }
            | CommandCall::ComputerGrantRemove { .. }
            | CommandCall::ComputerCapabilities
            | CommandCall::ComputerWake { .. }
            | CommandCall::ComputerStop { .. }
            | CommandCall::ComputerAdminInventory
            | CommandCall::ComputerAdminStop { .. }
            | CommandCall::ComputerDelete { .. }
            | CommandCall::ComputerSshProbe(_)
            | CommandCall::ComputerSshCreate(_)
            | CommandCall::ComputerSshUpdate(_) => Routed::Computers(self),
            CommandCall::ProviderAdd(_)
            | CommandCall::ProviderConnect(_)
            | CommandCall::ProviderRefresh { .. }
            | CommandCall::ProviderEdit(_)
            | CommandCall::ProviderRemove { .. }
            | CommandCall::CatalogList
            | CommandCall::CatalogShow { .. }
            | CommandCall::CatalogSearch(_)
            | CommandCall::CatalogStatus
            | CommandCall::CatalogRefresh
            | CommandCall::ProviderList
            | CommandCall::ModelList
            | CommandCall::ModelDefault { .. }
            | CommandCall::ModelSet(_)
            | CommandCall::ModelSetEnabled(_)
            | CommandCall::ModelReset { .. }
            | CommandCall::ProviderPreview(_)
            | CommandCall::ProviderTest(_) => Routed::Providers(self),
            CommandCall::McpAdd(_)
            | CommandCall::McpPreviewUrl(_)
            | CommandCall::McpList
            | CommandCall::McpTools { .. }
            | CommandCall::McpAppCall(_)
            | CommandCall::McpAppResource(_)
            | CommandCall::McpRemove { .. }
            | CommandCall::McpConnect { .. }
            | CommandCall::McpDisconnect(..)
            | CommandCall::McpSignInStart(_)
            | CommandCall::McpSignInStatus { .. }
            | CommandCall::McpSignInFinish { .. }
            | CommandCall::McpOAuthClientSet { .. }
            | CommandCall::McpOAuthClientClear { .. }
            | CommandCall::McpOAuthInfo { .. }
            | CommandCall::BotMcpEnable { .. }
            | CommandCall::BotMcpDisable { .. }
            | CommandCall::BotMcpCredentialSet { .. }
            | CommandCall::BotMcpCredentialClear { .. } => Routed::Mcp(self),
            CommandCall::SkillAdd(_)
            | CommandCall::SkillList { .. }
            | CommandCall::SkillDetail { .. }
            | CommandCall::SkillUpdate(_)
            | CommandCall::SkillRemove { .. }
            | CommandCall::BotSkillEnable { .. }
            | CommandCall::BotSkillDisable { .. }
            | CommandCall::SkillDraftConfirm(_)
            | CommandCall::SkillDraftDismiss(_)
            | CommandCall::SkillDraftShow(_)
            | CommandCall::SkillSaveUndo(_) => Routed::Skill(self),
            CommandCall::PluginInstallPinned { .. }
            | CommandCall::PluginDetail { .. }
            | CommandCall::PluginPreview { .. }
            | CommandCall::PluginBrowse { .. }
            | CommandCall::PluginPreviewIndex { .. }
            | CommandCall::PluginInstallIndex { .. }
            | CommandCall::PluginPreviewUrl(_)
            | CommandCall::PluginInstallUrl(_)
            | CommandCall::PublicDirectorySearch { .. }
            | CommandCall::PluginList
            | CommandCall::PluginRemove { .. }
            | CommandCall::PluginEnable { .. }
            | CommandCall::PluginDisable { .. } => Routed::Plugins(self),
            CommandCall::AttentionList
            | CommandCall::SummonDismiss { .. }
            | CommandCall::ChatSuggestions { .. }
            | CommandCall::ChatNextPrompt(_)
            | CommandCall::ChatNextPromptCancel(_)
            | CommandCall::DigestSnapshot { .. }
            | CommandCall::DigestAck { .. } => Routed::Attention(self),
            CommandCall::SubagentList { .. }
            | CommandCall::SubagentShow { .. }
            | CommandCall::SubagentStop { .. }
            | CommandCall::RunStop { .. }
            | CommandCall::RunShow { .. }
            | CommandCall::RunUsage { .. }
            | CommandCall::RunContext { .. }
            | CommandCall::RunList(_)
            | CommandCall::BotActiveRuns(_)
            | CommandCall::RunTrace(_)
            | CommandCall::RunItemDetail(_) => Routed::Runs(self),
            CommandCall::AutomationList { .. }
            | CommandCall::AutomationCreate(_)
            | CommandCall::AutomationUpdate(_)
            | CommandCall::AutomationRemove { .. }
            | CommandCall::AutomationRun { .. }
            | CommandCall::AutomationHistory { .. }
            | CommandCall::AutomationWebhookSecretGenerate(_)
            | CommandCall::AutomationWebhookTest(_)
            | CommandCall::AutomationFire(_) => Routed::Automation(self),
            CommandCall::MemoryList { .. }
            | CommandCall::MemorySave { .. }
            | CommandCall::MemoryRemove { .. } => Routed::Memory(self),
            CommandCall::VaultList { .. }
            | CommandCall::VaultSet(_)
            | CommandCall::VaultRemove { .. }
            | CommandCall::VaultSubmit { .. }
            | CommandCall::VaultSubmitScoped(_)
            | CommandCall::VaultDecline { .. }
            | CommandCall::VaultUpdate(_)
            | CommandCall::VaultReplace { .. } => Routed::Vault(self),
        }
    }
}

/// The per-command values every dispatcher reads: who asks, from where, and
/// the receipt identity a retry replays.
pub(super) struct Route<'a> {
    pub(super) context: &'a CommandContext<'a>,
    pub(super) account: &'a Account,
    pub(super) session: &'a crate::identity::Session,
    pub(super) source_channel: Option<neha::record::MessageSourceChannel>,
    pub(super) command_id: Id,
    pub(super) fingerprint: String,
}

/// Hands one routed command to its domain dispatcher.
///
/// Each domain future is boxed at this edge: a dispatcher's future carries
/// the largest of its handlers' state, and seventeen of them would otherwise
/// stack up in one poll frame in debug builds.
pub(super) async fn dispatch(route: Route<'_>, routed: Routed) -> Result<Outcome, ApiError> {
    let Route {
        context,
        account,
        session,
        source_channel,
        command_id,
        fingerprint,
    } = route;
    match routed {
        Routed::Accounts(command) => {
            Box::pin(accounts::dispatch(
                &context.accounts_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Preferences(command) => {
            Box::pin(preferences::dispatch(
                &context.preferences_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Approvals(command) => {
            Box::pin(approvals::dispatch(
                &context.approvals_env(),
                account,
                source_channel,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Bots(command) => {
            Box::pin(bots::dispatch(
                &context.bots_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Chats(CommandCall::MessageSend(arguments)) => {
            Box::pin(super::message_send(
                &context.send_env(),
                account,
                session.id,
                command_id,
                fingerprint,
                arguments,
                source_channel,
            ))
            .await
        }
        Routed::Chats(command) => {
            Box::pin(chats::dispatch(
                &context.chats_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Board(command) => {
            Box::pin(board::dispatch(
                &context.board_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Page(command) => {
            Box::pin(page::dispatch(
                &context.page_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Computers(command) => {
            Box::pin(computers::dispatch(
                &context.computers_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Providers(command) => {
            Box::pin(providers::dispatch(
                &context.providers_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Mcp(command) => {
            Box::pin(mcp::dispatch(
                &context.mcp_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Skill(command) => {
            Box::pin(skill::dispatch(
                &context.skill_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Plugins(command) => {
            Box::pin(plugins::dispatch(
                &context.plugins_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Attention(command) => {
            Box::pin(attention::dispatch(
                &context.attention_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Runs(command) => {
            Box::pin(runs::dispatch(
                &context.runs_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Automation(command) => {
            Box::pin(automation::dispatch(
                &context.automation_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Memory(command) => {
            Box::pin(memory::dispatch(
                context.core(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Vault(command) => {
            Box::pin(vault::dispatch(
                &context.vault_env(),
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every command name, with the domain it must route to.
    ///
    /// The exhaustive match in [`RouteCommand::route`] already fails to
    /// compile for a new variant; this pin fails at runtime when a variant is
    /// routed to the wrong domain. A command whose arguments are all optional
    /// is decoded from its bare name and routed; the others are counted so
    /// the pin grows with them.
    const ROUTED_WITH_BARE_ARGUMENTS: usize = 21;

    const DOMAINS: &[(&str, &str)] = &[
        ("approval_decide", "approvals"),
        ("approval_exception_add", "approvals"),
        ("approval_exception_remove", "approvals"),
        ("approval_exception_toggle", "approvals"),
        ("approval_list", "approvals"),
        ("attention_list", "attention"),
        ("summon_dismiss", "attention"),
        ("automation_create", "automation"),
        ("automation_history", "automation"),
        ("automation_list", "automation"),
        ("automation_remove", "automation"),
        ("automation_run", "automation"),
        ("automation_update", "automation"),
        ("background_process_inspect", "computers"),
        ("background_process_list", "computers"),
        ("background_process_stop", "computers"),
        ("board_archive", "board"),
        ("board_canvas_save", "board"),
        ("board_create", "board"),
        ("board_delete", "board"),
        ("board_file_delete", "board"),
        ("board_grant_revoke", "board"),
        ("board_grant_set", "board"),
        ("board_library", "board"),
        ("board_list", "board"),
        ("board_show", "board"),
        ("board_update", "board"),
        ("bot_create", "bots"),
        ("bot_delete", "bots"),
        ("bot_list", "bots"),
        ("bot_mcp_credential_clear", "mcp"),
        ("bot_mcp_credential_set", "mcp"),
        ("bot_mcp_disable", "mcp"),
        ("bot_mcp_enable", "mcp"),
        ("bot_move", "bots"),
        ("bot_sharing", "bots"),
        ("bot_show", "bots"),
        ("bot_skill_disable", "skill"),
        ("bot_skill_enable", "skill"),
        ("bot_temp_chat_create", "bots"),
        ("bot_temp_chat_revoke", "bots"),
        ("bot_temp_chat_status", "bots"),
        ("bot_template_export", "bots"),
        ("bot_template_import", "bots"),
        ("bot_template_preview", "bots"),
        ("bot_template_publish", "bots"),
        ("bot_template_revoke", "bots"),
        ("bot_template_status", "bots"),
        ("bot_update", "bots"),
        ("catalog_list", "providers"),
        ("catalog_refresh", "providers"),
        ("catalog_search", "providers"),
        ("catalog_show", "providers"),
        ("catalog_status", "providers"),
        ("chat_list", "chats"),
        ("chat_open", "chats"),
        ("entity_resolve", "chats"),
        ("chat_read", "chats"),
        ("chat_suggestions", "attention"),
        ("chat_next_prompt", "attention"),
        ("chat_next_prompt_cancel", "attention"),
        ("computer_add", "computers"),
        ("computer_admin_inventory", "computers"),
        ("computer_admin_stop", "computers"),
        ("computer_app_foreground_policy_set", "computers"),
        ("computer_app_grant_revoke", "computers"),
        ("computer_apply_update", "computers"),
        ("computer_capabilities", "computers"),
        ("computer_create", "computers"),
        ("computer_delete", "computers"),
        ("computer_execution_policy_set", "computers"),
        ("computer_grant_add", "computers"),
        ("computer_grant_remove", "computers"),
        ("computer_list", "computers"),
        ("computer_mcp_config_get", "computers"),
        ("computer_mcp_config_set", "computers"),
        ("computer_mcp_test", "computers"),
        ("computer_permission_request", "computers"),
        ("computer_rename", "computers"),
        ("computer_reset", "computers"),
        ("computer_revoke", "computers"),
        ("computer_set_update_policy", "computers"),
        ("computer_ssh_create", "computers"),
        ("computer_ssh_probe", "computers"),
        ("computer_ssh_update", "computers"),
        ("computer_stop", "computers"),
        ("computer_update", "computers"),
        ("computer_wake", "computers"),
        ("control_decide", "approvals"),
        ("control_release", "approvals"),
        ("conversation_list", "chats"),
        ("conversation_read", "chats"),
        ("digest_ack", "attention"),
        ("digest_snapshot", "attention"),
        ("feature_flags", "accounts"),
        ("file_list", "chats"),
        ("group_archive", "chats"),
        ("group_bot_subscribe", "chats"),
        ("group_canvas_save", "chats"),
        ("group_create", "chats"),
        ("group_delete", "chats"),
        ("group_grant_revoke", "chats"),
        ("group_grant_set", "chats"),
        ("group_leave", "chats"),
        ("group_list", "chats"),
        ("group_member_add", "chats"),
        ("group_member_remove", "chats"),
        ("group_show", "chats"),
        ("group_threads_list", "chats"),
        ("thread_archive", "board"),
        ("work_plan_clear", "chats"),
        ("group_update", "chats"),
        ("labs_set", "accounts"),
        ("library_pin_set", "page"),
        ("mcp_add", "mcp"),
        ("mcp_app_call", "mcp"),
        ("mcp_app_resource", "mcp"),
        ("mcp_connect", "mcp"),
        ("mcp_disconnect", "mcp"),
        ("mcp_list", "mcp"),
        ("mcp_o_auth_client_clear", "mcp"),
        ("mcp_o_auth_client_set", "mcp"),
        ("mcp_o_auth_info", "mcp"),
        ("mcp_preview_url", "mcp"),
        ("mcp_remove", "mcp"),
        ("mcp_sign_in_finish", "mcp"),
        ("mcp_sign_in_start", "mcp"),
        ("mcp_sign_in_status", "mcp"),
        ("mcp_tools", "mcp"),
        ("memory_list", "memory"),
        ("memory_remove", "memory"),
        ("memory_save", "memory"),
        ("message_send", "chats"),
        ("model_default", "providers"),
        ("model_list", "providers"),
        ("model_reset", "providers"),
        ("model_set", "providers"),
        ("model_set_enabled", "providers"),
        ("notification_list", "preferences"),
        ("notification_mute", "preferences"),
        ("page_delete", "page"),
        ("page_library", "page"),
        ("page_public_link_enable", "page"),
        ("page_public_link_revoke", "page"),
        ("page_rename", "page"),
        ("page_sharing", "page"),
        ("page_show", "page"),
        ("personal_web_search_set", "accounts"),
        ("plugin_browse", "plugins"),
        ("plugin_detail", "plugins"),
        ("plugin_disable", "plugins"),
        ("plugin_enable", "plugins"),
        ("plugin_install_index", "plugins"),
        ("plugin_install_pinned", "plugins"),
        ("plugin_install_url", "plugins"),
        ("plugin_list", "plugins"),
        ("plugin_preview", "plugins"),
        ("plugin_preview_index", "plugins"),
        ("plugin_preview_url", "plugins"),
        ("plugin_remove", "plugins"),
        ("preference_approval_mode_set", "preferences"),
        ("preference_list", "preferences"),
        ("preference_set", "preferences"),
        ("presence_report", "preferences"),
        ("provider_add", "providers"),
        ("provider_connect", "providers"),
        ("provider_edit", "providers"),
        ("provider_list", "providers"),
        ("provider_preview", "providers"),
        ("provider_refresh", "providers"),
        ("provider_remove", "providers"),
        ("provider_test", "providers"),
        ("public_directory_search", "plugins"),
        ("question_decide", "approvals"),
        ("question_list", "approvals"),
        ("quota_status", "accounts"),
        ("read_mark", "preferences"),
        ("read_mark_all_threads", "preferences"),
        ("read_mark_unread", "preferences"),
        ("read_state_list", "preferences"),
        ("rule_add", "approvals"),
        ("rule_list", "approvals"),
        ("rule_remove", "approvals"),
        ("run_item_detail", "runs"),
        ("run_list", "runs"),
        ("bot_active_runs", "runs"),
        ("run_show", "runs"),
        ("run_stop", "runs"),
        ("run_trace", "runs"),
        ("run_usage", "runs"),
        ("search", "chats"),
        ("skill_add", "skill"),
        ("skill_detail", "skill"),
        ("skill_draft_confirm", "skill"),
        ("skill_draft_dismiss", "skill"),
        ("skill_draft_show", "skill"),
        ("skill_list", "skill"),
        ("skill_remove", "skill"),
        ("skill_save_undo", "skill"),
        ("skill_update", "skill"),
        ("space_info", "accounts"),
        ("space_quota_default_set", "accounts"),
        ("space_quota_get", "accounts"),
        ("space_quota_member_set", "accounts"),
        ("space_quotas_update", "accounts"),
        ("space_review_model_set", "preferences"),
        ("space_settings", "accounts"),
        ("space_update", "accounts"),
        ("space_web_search_set", "accounts"),
        ("subagent_list", "runs"),
        ("subagent_show", "runs"),
        ("subagent_stop", "runs"),
        ("task_cancel", "board"),
        ("task_complete", "board"),
        ("task_archive", "board"),
        ("task_archive_completed", "board"),
        ("task_create", "board"),
        ("task_list", "board"),
        ("task_promote", "board"),
        ("task_reopen", "board"),
        ("task_set_state", "board"),
        ("task_show", "board"),
        ("task_status_refresh", "chats"),
        ("task_update", "board"),
        ("usage_summary", "accounts"),
        ("user_list", "accounts"),
        ("user_set_role", "accounts"),
        ("user_transfer", "accounts"),
        ("vault_decline", "vault"),
        ("vault_list", "vault"),
        ("vault_remove", "vault"),
        ("vault_replace", "vault"),
        ("vault_set", "vault"),
        ("vault_submit", "vault"),
        ("vault_submit_scoped", "vault"),
        ("vault_update", "vault"),
        ("web_search_get", "accounts"),
        ("web_search_test", "accounts"),
    ];

    #[test]
    fn every_command_routes_to_its_pinned_domain() {
        let mut routed = 0;
        for (name, domain) in DOMAINS {
            let Ok(command) = serde_json::from_value::<CommandCall>(
                serde_json::json!({"name": name, "args": {}}),
            ) else {
                continue;
            };
            let routed_domain = match command.route() {
                Routed::Accounts(_) => "accounts",
                Routed::Preferences(_) => "preferences",
                Routed::Approvals(_) => "approvals",
                Routed::Bots(_) => "bots",
                Routed::Chats(_) => "chats",
                Routed::Board(_) => "board",
                Routed::Page(_) => "page",
                Routed::Computers(_) => "computers",
                Routed::Providers(_) => "providers",
                Routed::Mcp(_) => "mcp",
                Routed::Skill(_) => "skill",
                Routed::Plugins(_) => "plugins",
                Routed::Attention(_) => "attention",
                Routed::Runs(_) => "runs",
                Routed::Automation(_) => "automation",
                Routed::Memory(_) => "memory",
                Routed::Vault(_) => "vault",
            };
            assert_eq!(routed_domain, *domain, "{name} routes to the wrong domain");
            routed += 1;
        }
        assert_eq!(
            routed, ROUTED_WITH_BARE_ARGUMENTS,
            "the pin grew or shrank; update it with the command"
        );
    }
}
