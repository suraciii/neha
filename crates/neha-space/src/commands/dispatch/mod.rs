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
            | CommandCall::ChatOpen { .. }
            | CommandCall::FileList { .. }
            | CommandCall::ChatRead { .. }
            | CommandCall::ConversationRead { .. }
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
            | CommandCall::ComputerCreate(_)
            | CommandCall::ComputerUpdate(_)
            | CommandCall::ComputerExecutionPolicySet { .. }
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
            | CommandCall::McpSignInStart(_)
            | CommandCall::McpSignInStatus { .. }
            | CommandCall::McpSignInFinish { .. }
            | CommandCall::McpOAuthClientSet { .. }
            | CommandCall::McpOAuthClientClear { .. }
            | CommandCall::McpOAuthInfo { .. }
            | CommandCall::BotMcpEnable { .. }
            | CommandCall::BotMcpDisable { .. } => Routed::Mcp(self),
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
            | CommandCall::ChatSuggestions { .. }
            | CommandCall::DigestSnapshot { .. }
            | CommandCall::DigestAck { .. } => Routed::Attention(self),
            CommandCall::SubagentList { .. }
            | CommandCall::SubagentShow { .. }
            | CommandCall::SubagentStop { .. }
            | CommandCall::RunStop { .. }
            | CommandCall::RunShow { .. }
            | CommandCall::RunList(_)
            | CommandCall::RunTrace(_)
            | CommandCall::RunItemDetail(_) => Routed::Runs(self),
            CommandCall::AutomationList { .. }
            | CommandCall::AutomationCreate(_)
            | CommandCall::AutomationUpdate(_)
            | CommandCall::AutomationRemove { .. }
            | CommandCall::AutomationRun { .. }
            | CommandCall::AutomationHistory { .. } => Routed::Automation(self),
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
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Preferences(command) => {
            Box::pin(preferences::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Approvals(command) => {
            Box::pin(approvals::dispatch(
                context,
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
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Chats(command) => {
            Box::pin(chats::dispatch(
                context,
                account,
                session,
                source_channel,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Board(command) => {
            Box::pin(board::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Page(command) => {
            Box::pin(page::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Computers(command) => {
            Box::pin(computers::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Providers(command) => {
            Box::pin(providers::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Mcp(command) => {
            Box::pin(mcp::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Skill(command) => {
            Box::pin(skill::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Plugins(command) => {
            Box::pin(plugins::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Attention(command) => {
            Box::pin(attention::dispatch(context, account, command)).await
        }
        Routed::Runs(command) => {
            Box::pin(runs::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Automation(command) => {
            Box::pin(automation::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Memory(command) => {
            Box::pin(memory::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
        Routed::Vault(command) => {
            Box::pin(vault::dispatch(
                context,
                account,
                command_id,
                fingerprint,
                command,
            ))
            .await
        }
    }
}
