//! Writes the client's wire types and endpoint paths from the Rust definitions.
//!
//! `just wire-types` runs this into a fresh directory and diffs it against the
//! committed one, so a removed type cannot leave a stale file behind. One
//! process exports every type: a test binary per crate would export each
//! type's dependencies too, and the second crate's run would truncate the
//! first crate's file with only the types it could see. The endpoint table
//! feeds the browser, Desktop, and Android clients from the same run.

use ts_rs::{Config, TS};

/// Exports every listed type to the file its `export_to` attribute names.
macro_rules! export {
    ($config:expr, $($ty:ty),+ $(,)?) => {{
        let config = $config;
        $(
            <$ty as TS>::export(config)
                .unwrap_or_else(|error| panic!("cannot export {}: {error}", stringify!($ty)));
        )+
    }};
}

fn main() {
    let config = Config::from_env();
    export!(
        &config,
        // The record's vocabulary.
        neha::record::ActionFinished,
        neha::record::ActionStarted,
        neha::record::ActionStatus,
        neha::record::ApprovalApp,
        neha::record::ApprovalDecided,
        neha::record::ApprovalExpired,
        neha::record::ApprovalReason,
        neha::record::ApprovalScope,
        neha::record::ApprovalRequested,
        neha::record::PinnedMcpUrlApproval,
        neha::record::ApprovalExceptionAdded,
        neha::record::ApprovalExceptionRemoved,
        neha::record::ApprovalExceptionToggled,
        neha::record::LabsFlagSet,
        neha::record::OutgoingDraft,
        neha::record::OutgoingDraftBinding,
        neha::record::OutgoingDraftKind,
        neha::record::OutgoingDraftSpec,
        neha::record::OutgoingDraftValues,
        neha::record::Author,
        neha::record::BotAccess,
        neha::record::BotAccessChanged,
        neha::record::BotCreated,
        neha::record::BotDeleted,
        neha::record::BotMoved,
        neha::record::BotRenamed,
        neha::record::BotUpdated,
        neha::record::BotTemplateLinkPublished,
        neha::record::BotTemplateLinkRevoked,
        neha::record::BotTemplateCardMode,
        neha::record::BotTemplateCardReference,
        neha::record::CardData,
        neha::record::ViewCardAction,
        neha::record::ViewCardBadgeTone,
        neha::record::ViewCardInput,
        neha::record::ViewCardMeterTone,
        neha::record::ViewCardNode,
        neha::record::ViewCardTab,
        neha::record::ViewCardTone,
        neha::record::PromoteWidgetResult,
        neha::record::WidgetCardInput,
        neha::record::WidgetLib,
        neha::record::WidgetTheme,
        neha::record::AppContextEntry,
        neha::record::AutomationRef,
        neha::record::Caution,
        neha::record::ChatCreated,
        neha::record::Compacted,
        neha::record::ComputerCreated,
        neha::record::ComputerSharing,
        neha::record::ComputerUpdated,
        neha::record::ScreenGeometry,
        neha::computer::McpServerInfo,
        neha::computer::McpServerState,
        neha::computer::ComputerUpdateStatus,
        neha::computer::UpdateUnavailableReason,
        neha::computer::ComputerUpdateCapability,
        neha::computer::ComputerFeature,
        neha::computer::ComputerUpdateNotice,
        neha::computer::UpdateStage,
        neha::computer::ComputerUpdateProgress,
        neha::computer::ComputerMcpServerConfig,
        neha::computer::ComputerMcpServerConfigInput,
        neha::record::SshAuthKind,
        neha::record::SshComputerConfig,
        neha::record::CredentialExpired,
        neha::record::ComputerRenamed,
        neha::record::ComputerDeleted,
        neha::record::ComputerGrantAdded,
        neha::record::ComputerGrantRemoved,
        neha::record::ComputerAppGrantSet,
        neha::record::ComputerAppGrantRevoked,
        neha::record::ComputerAppForegroundPolicySet,
        neha::record::Event,
        neha::record::EventData,
        neha::record::EventKind,
        neha::folder::PathStyle,
        neha::record::FileAdded,
        neha::record::GroupArchived,
        neha::record::GroupBotSubscription,
        neha::record::GroupBotSubscriptionSet,
        neha::record::GroupCreated,
        neha::record::GroupDeleted,
        neha::record::GroupGrantRevoked,
        neha::record::GroupGrantSet,
        neha::record::GroupMemberAdded,
        neha::record::GroupMemberRef,
        neha::record::GroupPrincipal,
        neha::record::GroupRole,
        neha::record::GroupUpdated,
        neha::record::InFlightMode,
        neha::record::GroupMemberRemoved,
        neha::record::GroupStateChanged,
        neha::record::GroupBoardSet,
        neha::record::GroupCanvasSaved,
        neha::record::ThreadArchiveSource,
        neha::record::ThreadArchived,
        neha::record::TaskCreated,
        neha::record::TaskUpdated,
        neha::record::TaskStateChanged,
        neha::record::TaskState,
        neha::record::TaskTransitionSource,
        neha_space_api::state::TaskStateTransition,
        neha::record::BoardCreated,
        neha::record::BoardUpdated,
        neha::record::BoardArchived,
        neha::record::BoardGrantSet,
        neha::record::BoardGrantRevoked,
        neha::record::BoardCanvasSaved,
        neha::record::BoardDeleted,
        neha::record::FileDeleted,
        neha::record::Handoff,
        neha::record::MemoryAdded,
        neha::record::MemoryAnswered,
        neha::record::MemoryRemoved,
        neha::record::MessageAdded,
        neha::record::NotificationMuted,
        neha::record::NotificationScope,
        neha::record::SummonAdded,
        neha::record::SummonDismissed,
        neha::record::SummonKind,
        neha::record::McpScope,
        neha::record::McpServerAuthRequired,
        neha::record::ModelData,
        neha::record::PageAccess,
        neha::record::PageAccessChanged,
        neha::record::PageCardReference,
        neha::record::PageCreated,
        neha::record::PageDeleted,
        neha::record::PageRenamed,
        neha::record::PageSaved,
        neha::record::PlanEntry,
        neha::record::PlanState,
        neha::record::PlanUpdated,
        neha::record::ProviderAdded,
        neha::record::ProviderKeyReplaced,
        neha::record::ProviderUpdated,
        neha::record::ProviderModelsUpdated,
        neha::record::ProviderRemoved,
        neha::record::QuestionDecided,
        neha::record::QuestionDecision,
        neha::record::QuestionExpired,
        neha::record::QuestionAnswer,
        neha::record::QuestionField,
        neha::record::QuestionFieldAnswer,
        neha::record::QuestionFieldKind,
        neha::record::QuestionInput,
        neha::record::QuestionRequested,
        neha::record::RecordedCall,
        neha::record::RuleAdded,
        neha::record::RuleEffect,
        neha::record::RuleRemoved,
        neha::record::RunAccess,
        neha::record::RunComputerAccess,
        neha::record::RunContext,
        neha::record::RunFinished,
        neha::record::RunPlanned,
        neha::record::RunOrigin,
        neha::record::RunSteered,
        neha::record::RunQueued,
        neha::record::RunReply,
        neha::record::SkillLibrary,
        neha::record::RunStarted,
        neha::record::RunStatus,
        neha::record::RunStopCause,
        neha::record::RunStep,
        neha::record::RunWaitReason,
        neha::record::RunWaiting,
        neha::record::SkippedCall,
        neha::record::ScreenControl,
        neha::record::ScreenControlAction,
        neha::record::ShellOutput,
        neha::record::SpaceUpdated,
        neha::record::SpaceQuotasUpdated,
        neha::record::SpaceLimitsUpdated,
        neha::record::SpaceReviewModel,
        neha::record::AutomationDaily,
        neha::record::AutomationMonthly,
        neha::record::AutomationOutcome,
        neha::record::AutomationSchedule,
        neha::record::AutomationSkipReason,
        neha::record::AutomationTrigger,
        neha::record::AutomationWatch,
        neha::record::AutomationWeekday,
        neha::record::AutomationWeekly,
        neha::record::AutomationAdded,
        neha::record::AutomationAutoPaused,
        neha::record::AutomationFingerprint,
        neha::record::AutomationFired,
        neha::record::AutomationRemoved,
        neha::record::AutomationStopped,
        neha::record::AutomationUpdate,
        neha::record::AutomationWebhook,
        neha::record::WebhookAuthMode,
        neha::record::ControlAnswer,
        neha::record::ApprovalMode,
        neha::record::LocalExecutionPolicy,
        neha::record::LocalExecutionPolicySet,
        neha::record::UserApprovalMode,
        neha::record::UserInFlightMode,
        neha::record::UserPrimaryBotSet,
        neha::record::UserJoined,
        neha::record::UserUpdated,
        neha::record::UserWebSearchSet,
        neha::record::UserTransferred,
        neha::record::UserRemoved,
        neha::record::InvitationChanged,
        neha::record::PageTransferred,
        neha::record::PageArchived,
        neha::record::PagePublicLinkEnabled,
        neha::record::PagePublicLinkRevoked,
        neha::record::SubagentAnswered,
        neha::record::SkillAdded,
        neha::record::SkillUpdated,
        neha::record::SkillRemoved,
        neha::record::BotSkillEnabled,
        neha::record::BotSkillDisabled,
        neha::record::McpServerAdded,
        neha::record::McpServerUpdated,
        neha::record::McpServerRemoved,
        neha::record::McpOAuthClientSet,
        neha::record::McpOAuthClientCleared,
        neha::record::BotMcpEnabled,
        neha::record::BotMcpDisabled,
        neha::record::PluginInstalled,
        neha::record::PluginUpdated,
        neha::record::PluginRemoved,
        neha::record::PluginEnabled,
        neha::record::PluginDisabled,
        neha::record::PluginReported,
        neha::record::RunResumed,
        neha::record::RunResumeReason,
        neha::record::SkillScript,
        neha::record::SkillFile,
        neha::record::SkillSaveCardState,
        neha::record::SkillSaveCardReference,
        neha::record::SkillSaveReason,
        neha::record::VaultAnswered,
        neha::record::VaultDeclined,
        neha::record::VaultRemoved,
        neha::record::VaultRequestGranted,
        neha::record::VaultRequested,
        neha::record::VaultSaved,
        neha::record::VaultUpdated,
        neha::record::VaultUsed,
        // The Deployment topology vocabulary.
        neha::client_downloads::ClientDownloadPlatform,
        neha::client_downloads::ClientDownloadSource,
        neha::client_downloads::ClientDownloadsConfig,
        neha::client_downloads::ClientDownloadsStatus,
        neha::deployment::AddressMode,
        neha::deployment::DeploymentMode,
        neha::deployment::UxMode,
        // The feature flag vocabulary.
        neha::flags::FlagReason,
        neha::flags::FlagStage,
        neha::flags::LabsScope,
        // The identity vocabulary.
        neha::role::Role,
        // The memory vocabulary.
        neha::memory::MemoryKind,
        neha::memory::MemoryScope,
        neha::memory::MemorySourceKind,
        // The Vault vocabulary.
        neha::vault::VaultBots,
        neha::vault::VaultFieldFormat,
        neha::vault::VaultFieldSpec,
        neha::vault::VaultFieldType,
        neha::vault::VaultKind,
        neha::vault::VaultObjectType,
        neha::vault::VaultSchema,
        neha::vault::VaultTemplate,
        neha::vault::VaultVariable,
        // The Bot template vocabulary.
        neha::template::BotTemplate,
        neha::template::BotTemplatePlugin,
        neha::template::BotTemplateReference,
        neha::template::BotTemplateSkill,
        neha::template::BotTemplateSkillScript,
        neha::template::BotTemplateSummary,
        neha::template::TemplateSecretHit,
        neha::template::TemplateSecretRule,
        neha::template::TemplateSecretScan,
        neha::template::TemplateSecretSeverity,
        // The command surface.
        neha::surface::BotCreate,
        neha::surface::BotPicture,
        neha::surface::BotPictureColour,
        neha::surface::CatCoatsId,
        neha::surface::CatEarsId,
        neha::surface::GrokbotGaze,
        neha::surface::GrokbotShape,
        neha::surface::GummyMaterial,
        neha::surface::PixelGuildCompanion,
        neha::surface::PixelGuildVariant,
        neha::surface::BotResponseMode,
        neha::surface::BotSharing,
        neha::surface::BotTempChatCreate,
        neha::surface::BotTempChatRevoke,
        neha::surface::BotTempChatStatus,
        neha::surface::BotTemplateExport,
        neha::surface::BotTemplateImport,
        neha::surface::BotTemplatePreview,
        neha::surface::BotTemplatePublish,
        neha::surface::BotTemplateRevoke,
        neha::surface::BotTemplateStatus,
        neha::surface::BotUpdate,
        neha::surface::ComputerCreate,
        neha::surface::BackgroundProcessInspect,
        neha::surface::BackgroundProcessList,
        neha::surface::BackgroundProcessStatus,
        neha::surface::BackgroundProcessStop,
        neha::surface::BackgroundProcessView,
        neha::surface::DeferredWakeCancel,
        neha::surface::DeferredWakeCancelResult,
        neha::surface::DeferredWakeItem,
        neha::surface::DeferredWakeList,
        neha::surface::DeferredWakeListResult,
        neha::surface::BackgroundProcessConversation,
        neha::surface::BackgroundProcessConversationTurn,
        neha::coding_conversation::CodingAgentKind,
        neha::coding_conversation::CodingTurnStatus,
        neha::surface::ComputerSshCreate,
        neha::surface::ComputerSshProbe,
        neha::surface::ComputerSshUpdate,
        neha::surface::ComputerUpdate,
        neha::surface::SshAuthInput,
        neha::surface::ClientFrame,
        neha::surface::CommandCall,
        neha::surface::ArchiveFilter,
        neha::surface::StoredWebSearchConfig,
        neha::surface::WebSearchMode,
        neha::surface::WebSearchProviderKind,
        neha::surface::WebSearchConfigView,
        neha::surface::WebSearchSettingsView,
        neha::surface::WebSearchTestResult,
        neha::model::WebActivityKind,
        neha::model::WebSource,
        neha::model::WebActivityRecord,
        neha::model::SpeechRole,
        neha::model::RealtimeDialogKind,
        neha::surface::LabsSet,
        neha::surface::SpaceLimitsUpdate,
        neha::surface::FileSummary,
        neha::entity_ref::EntityRefKind,
        neha::surface::ContainerKind,
        neha::surface::EntityResolve,
        neha::surface::EntityResolveQuery,
        neha::surface::EntityResolveResult,
        neha::surface::ResolvedEntity,
        neha::surface::GroupCreate,
        neha::surface::GroupUpdate,
        neha::surface::McpAdd,
        neha::surface::McpAppCall,
        neha::surface::McpAppResource,
        neha::surface::McpDisconnect,
        neha::surface::McpSignInStart,
        neha::surface::MessageSend,
        neha::surface::ChatNextPrompt,
        neha::surface::ChatNextPromptCancel,
        neha::surface::DispatchTarget,
        neha::surface::MessageSendResult,
        neha::surface::PageLibraryView,
        neha::surface::PageSummary,
        neha::surface::PageView,
        neha::surface::LibraryPageCursor,
        neha::surface::SkillAdd,
        neha::surface::SkillAddScript,
        neha::surface::SkillDraftConfirm,
        neha::surface::SkillDraftDismiss,
        neha::surface::SkillDraftShow,
        neha::surface::SkillSaveUndo,
        neha::surface::SkillUpdate,
        neha::surface::ModelOverrides,
        neha::surface::ModelFieldSources,
        neha::surface::ThinkingOverride,
        neha::surface::ModelOverrideField,
        neha::surface::ModelSource,
        neha::surface::ProviderDiscoveryMode,
        neha::surface::ModelDeclaration,
        neha::surface::AutomationCreate,
        neha::surface::AutomationWebhookSecretGenerate,
        neha::surface::AutomationWebhookTest,
        neha::surface::AutomationFire,
        neha::surface::ProviderAdd,
        neha::surface::ProviderConnect,
        neha::surface::ProviderEdit,
        neha::surface::ProviderPreview,
        neha::surface::ProviderTest,
        neha::surface::CatalogSearch,
        neha::surface::ModelSet,
        neha::surface::ModelSetEnabled,
        neha::surface::ProviderProtocol,
        neha::surface::ActionDetail,
        neha::surface::RunContextBreakdown,
        neha::surface::RunContextResult,
        neha::surface::RunItemDetail,
        neha::surface::RunItemDetailResult,
        neha::surface::RunItemTarget,
        neha::surface::RunList,
        neha::surface::RunListItem,
        neha::surface::BotConcurrency,
        neha::surface::RunListResult,
        neha::surface::BotActiveRuns,
        neha::surface::BotActiveRunsResult,
        neha::surface::RunQueueReason,
        neha::surface::RunStepKind,
        neha::surface::RunWaitingKind,
        neha::surface::RunCreatedBot,
        neha::surface::RunSummary,
        neha::surface::RunSummaryAction,
        neha::surface::RunSummaryActionCount,
        neha::surface::RunTrace,
        neha::surface::RunTraceResult,
        neha::surface::Search,
        neha::surface::SearchCursor,
        neha::surface::SearchGroup,
        neha::surface::SearchKind,
        neha::surface::SearchResult,
        neha::surface::SearchResults,
        neha::surface::SearchSeqCursor,
        neha::surface::SearchTimeCursor,
        neha::surface::TaskStatusEntryHydration,
        neha::surface::TaskStatusHydration,
        neha::surface::TaskStatusRefreshResult,
        neha::surface::TaskStatusTargetKind,
        neha::surface::TaskStatusThreadTarget,
        neha::surface::TaskStatusWaitPointer,
        neha::surface::LiveActivity,
        neha::surface::WaitingKind,
        neha::surface::ServerFrame,
        neha::surface::StepReasoningDetail,
        neha::surface::Thinking,
        neha::surface::ThinkingApi,
        neha::surface::ThinkingLevel,
        neha::surface::ThinkingLevelInput,
        neha::surface::ThinkingOption,
        neha::surface::TraceAction,
        neha::surface::TraceDirection,
        neha::surface::TraceReasoning,
        neha::surface::TraceStep,
        neha::surface::TraceText,
        neha::surface::VaultGrant,
        neha::surface::VaultSet,
        neha::surface::VaultSubmission,
        neha::surface::VaultUpdate,
        // Usage, billing, and quota wire types.
        neha::usage::ProviderScope,
        neha::usage::PricingStatus,
        neha::usage::UsageCallKind,
        neha::usage::UsageKindFilter,
        neha::usage::ComputerUsageRow,
        neha::usage::TierPricing,
        neha::usage::ModelPricing,
        neha::usage::RealtimePricing,
        neha::usage::RealtimeUsage,
        neha::surface::UsageQueryScope,
        neha::surface::UsagePeriod,
        neha::surface::UsageSummaryRequest,
        neha::surface::MemberQuotaMode,
        neha::surface::MemberQuotaStatus,
        neha::surface::AccountCreditSummary,
        neha::surface::QuotaStatusResult,
        neha::surface::DailyUsagePoint,
        neha::surface::ModelUsageRow,
        neha::surface::BotUsageRow,
        neha::surface::OriginUsageRow,
        neha::surface::MemberUsageRow,
        neha::surface::UnpricedModelHint,
        neha::surface::UsageSummaryResult,
        neha::surface::SpaceQuotaGetResult,
        neha::surface::SpaceQuotaDefaultSet,
        neha::surface::SpaceQuotaMemberSet,
        // The rest of the shared vocabulary.
        neha::error::ErrorCode,
        neha::model::RunFailureCode,
        neha::usage::Usage,
        // The Space's projections.
        neha_space_api::ScreenErrorCode,
        neha_space_api::bootstrap::SpaceBootstrap,
        neha_space_api::bootstrap::WebhookReachability,
        neha_space_api::catalog::CatalogRefresh,
        neha_space_api::catalog::CatalogStatus,
        neha_space_api::plugins::PluginServerView,
        neha_space_api::plugins::PluginSkillView,
        neha_space_api::plugins::PluginView,
        neha_space_api::plugins::IndexEntryView,
        neha_space_api::plugins::PluginBrowseView,
        neha_space_api::plugins::PluginIndexView,
        neha_space_api::plugins::DirectoryEntryView,
        neha_space_api::plugins::DirectorySearchView,
        neha_space_api::plugins::McpUrlPreviewRequest,
        neha_space_api::plugins::McpUrlPreviewView,
        neha_space_api::plugins::UrlInstallRequest,
        neha_space_api::plugins::UrlPluginInput,
        neha_space_api::plugins::UrlPreviewRequest,
        neha_space_api::plugins::UrlPreviewView,
        neha_space_api::plugins::UrlToolView,
        neha_space_api::identity::Account,
        neha_space_api::state::ActionView,
        neha_space_api::state::ApprovalAudienceView,
        neha_space_api::state::ApprovalReviewContext,
        neha_space_api::state::ApprovalExceptionView,
        neha_space_api::state::BoardView,
        neha_space_api::state::BotView,
        neha_space_api::state::BotUsage,
        neha_space_api::state::BotTombstone,
        neha_space_api::state::ChatStatus,
        neha_space_api::state::ChatListEntry,
        neha_space_api::state::ChatView,
        neha_space_api::state::CanvasView,
        neha_space_api::state::ComputerAppGrantView,
        neha_space_api::state::ComputerAccess,
        neha_space_api::state::ComputerView,
        neha_space_api::state::SshStatus,
        neha_space_api::state::PlatformPermission,
        neha_space_api::state::ConversationView,
        neha_space_api::state::GroupMemberView,
        neha_space_api::state::GroupRunSummary,
        neha_space_api::state::GroupView,
        neha_space_api::state::LastMessagePreview,
        neha_space_api::state::MemoryView,
        neha_space_api::state::MessageView,
        neha_space_api::state::ModelView,
        neha_space_api::state::PlanProgress,
        neha_space_api::state::ProviderView,
        neha_space_api::state::QuestionView,
        neha_space_api::state::RunView,
        neha_space_api::state::RunWaitView,
        neha_space_api::state::AutomationFireView,
        neha_space_api::state::AutomationView,
        neha_space_api::state::StepView,
        neha_space_api::state::ThreadReplyView,
        neha_space_api::state::TaskView,
        neha_space_api::state::SubagentView,
        neha_space_api::state::ThreadSummary,
        neha_space_api::state::ThreadView,
        neha_space_api::state::UserView,
        neha_space_api::state::WorkPlan,
        neha_space_api::state::WorkPlanSummary,
        // The external chat channel's management DTOs.
        neha_space_api::channel::ChannelAuthPoll,
        neha_space_api::channel::ChannelAuthStarted,
        neha_space_api::channel::ChannelSummary,
        neha_space_api::channel::ChannelsResponse,
        neha_space_api::channel::TelegramAuthStarted,
        // The Control Plane's host DTOs.
        neha_host_api::HostErrorCode,
        neha_host_api::RegistrationMode,
        neha_space_api::directory::DepartureImpact,
        neha_host_api::AcceptInvitationResponse,
        neha_host_api::AccountBillingOverview,
        neha_host_api::AccountSpaceUsageRow,
        neha_host_api::AccountUsageSummary,
        neha_host_api::AdminAccountCreditDetail,
        neha_host_api::AdminAccountCreditRow,
        neha_host_api::AdminAccountUsageRow,
        neha_host_api::AdminAccountView,
        neha_host_api::AdminAccountsResponse,
        neha_host_api::AdminAddProviderRequest,
        neha_host_api::AdminBillingConfigPatch,
        neha_host_api::AdminCatalogResponse,
        neha_host_api::AdminCatalogVendor,
        neha_host_api::AdminCreditAdjustmentResponse,
        neha_host_api::AdminCreditBalanceView,
        neha_host_api::AdminCreditsOverview,
        neha_host_api::AdminMcpOAuthClientInput,
        neha_host_api::AdminMcpOAuthClientView,
        neha_host_api::AdminModelDeclaration,
        neha_host_api::AdminModelUpdatedResponse,
        neha_host_api::AdminModelView,
        neha_host_api::AdminModelsResponse,
        neha_host_api::AdminPluginBuiltinView,
        neha_host_api::AdminPluginIndex,
        neha_host_api::AdminPluginSettings,
        neha_host_api::AdminPluginSettingsView,
        neha_host_api::AdminPreviewModelView,
        neha_host_api::AdminPreviewModelsResponse,
        neha_host_api::AdminPreviewProviderRequest,
        neha_host_api::AdminProviderCreatedResponse,
        neha_host_api::AdminProviderTestResponse,
        neha_host_api::AdminProviderUpdatedResponse,
        neha_host_api::AdminProviderView,
        neha_host_api::AdminProviderRefreshedResponse,
        neha_host_api::AdminProvidersResponse,
        neha_host_api::AdminTestProviderDraftRequest,
        neha_host_api::AdminWebSearchKeyRequest,
        neha_host_api::AdminWebSearchUpdate,
        neha_host_api::AdminUpdateProviderRequest,
        neha_host_api::AdminSpaceView,
        neha_host_api::AdminSpacesResponse,
        neha_host_api::AdminSystemView,
        neha_host_api::AdminDailyUsage,
        neha_host_api::AdminComputerUsageRow,
        neha_host_api::AdminModelUsageRow,
        neha_host_api::AdminSpaceUsageRow,
        neha_host_api::AdminUsageSummary,
        neha_host_api::AdminUpdateModelRequest,
        neha_host_api::AcceptReceivedSpaceInvitationRequest,
        neha_host_api::AdmissionSettings,
        neha_host_api::AuthenticatorSetup,
        neha_host_api::BillingConfigResponse,
        neha_host_api::BrowserConnectPolled,
        neha_host_api::BrowserConnectStart,
        neha_host_api::BrowserConnectStarted,
        neha_host_api::ConnectPairResponse,
        neha_host_api::ConnectPairState,
        neha_host_api::routes::DirectPairRequest,
        neha_host_api::routes::DirectPairResponse,
        neha_host_api::routes::DirectPairState,
        neha_host_api::routes::DirectRenewGrantResponse,
        neha_host_api::ConsoleAccountCapability,
        neha_host_api::ConsoleAdminCapabilities,
        neha_host_api::ConsoleBillingCapability,
        neha_host_api::ConsoleCapabilities,
        neha_host_api::ConsoleInvitationsCapability,
        neha_host_api::ConsoleSection,
        neha_host_api::ConsoleSpacesCapability,
        neha_host_api::CreatedInvitation,
        neha_host_api::CreatedSpaceResponse,
        neha_host_api::DeploymentConfig,
        neha_host_api::EmailChangeResponse,
        neha_host_api::EnterDestination,
        neha_host_api::EnterSpaceRequest,
        neha_host_api::ExternalProviderView,
        neha_host_api::IdentitiesResponse,
        neha_host_api::LinkedIdentityResponse,
        neha_host_api::LinkedIdentityView,
        neha_host_api::DeviceApprovalResponse,
        neha_host_api::HostAccount,
        neha_host_api::HostAccountCreditGrant,
        neha_host_api::HostDeploymentConfig,
        neha_host_api::HostInvitation,
        neha_host_api::HostMe,
        neha_host_api::HostSpace,
        neha_host_api::InvitationsResponse,
        neha_host_api::MailTestResponse,
        neha_host_api::ReceivedSpaceInvitationAccepted,
        neha_host_api::ReceivedSpaceInvitationView,
        neha_host_api::ReceivedSpaceInvitationsResponse,
        neha_host_api::SessionView,
        neha_host_api::SpaceInvitationComplete,
        neha_host_api::SpaceInvitationInfo,
        neha_host_api::SpaceInvitationKind,
        neha_host_api::SpaceStatus,
        neha_host_api::SpaceView,
        neha_host_api::SpacesResponse,
        neha_host_api::UrlResponse,
        neha_host_api::PasskeyView,
        neha_space_api::directory::ReceivedInvitationCount,
        neha_space_api::directory::SpaceDirectoryInvitation,
        neha_space_api::directory::SpaceDirectoryInvitationCreated,
        neha_space_api::directory::SpaceDirectoryInvitationUrl,
        // Response helpers named only through a list result in the map.
        neha_space_api::responses::ApprovalCard,
        neha_space_api::responses::ApprovalCardFull,
        neha_space_api::responses::ApprovalScopeDisplay,
        neha_space_api::responses::BotTempChatRevokeResult,
        neha_space_api::responses::BotTempChatStatusResult,
        neha_space_api::responses::BotTemplateExportResult,
        neha_space_api::responses::BotTemplateImportResult,
        neha_space_api::responses::BotTemplatePluginState,
        neha_space_api::responses::BotTemplatePluginStatus,
        neha_space_api::responses::BotTemplatePreviewResult,
        neha_space_api::responses::BotTemplatePublishResult,
        neha_space_api::responses::BotTemplateRevokeResult,
        neha_space_api::responses::BotTemplateStatusResult,
        neha_space_api::responses::BotThreadListResult,
        neha_space_api::responses::BotThreadSummary,
        neha_space_api::responses::CatalogModelMatch,
        neha_space_api::responses::CatalogVendor,
        neha_space_api::responses::FeatureFlagDetailView,
        neha_space_api::responses::LabFlagView,
        neha_space_api::responses::LabsSetResult,
        neha_space_api::responses::InstalledPlugin,
        neha_space_api::responses::InstalledPluginServer,
        neha_space_api::responses::InstalledPluginSkill,
        neha_space_api::responses::McpConnectionReason,
        neha_space_api::responses::McpCredentialKind,
        neha_space_api::responses::McpServer,
        neha_space_api::responses::Rule,
        neha_space_api::responses::Skill,
        neha_space_api::responses::SkillDraftConfirmResult,
        neha_space_api::responses::SkillDraftDismissResult,
        neha_space_api::responses::SkillDraftScriptView,
        neha_space_api::responses::SkillDraftView,
        neha_space_api::responses::SkillSaveUndoResult,
        neha_space_api::directory::SpaceDirectoryMember,
        // The voice endpoints and the live conversation socket.
        neha_space_api::voice::VoiceClientFrame,
        neha_space_api::voice::VoiceConfig,
        neha_space_api::voice::VoiceDictateClientFrame,
        neha_space_api::voice::VoiceDictateServerFrame,
        neha_space_api::voice::VoiceModelOption,
        neha_space_api::voice::VoiceRealtimeConfig,
        neha_space_api::voice::VoiceRealtimeModelOption,
        neha_space_api::voice::VoiceRoleConfig,
        neha_space_api::voice::VoiceServerFrame,
        neha_space_api::voice::VoiceSpeechRequest,
        neha_space_api::voice::VoiceSpeechApi,
        neha_space_api::voice::VoiceTranscribeResult,
    );
    // The browser client states this version in its hello frame and the Space
    // refuses another; exporting it here keeps the two from drifting apart.
    let export_dir = std::env::var("TS_RS_EXPORT_DIR").unwrap_or_else(|_| "./bindings".to_owned());
    let surface = std::path::Path::new(&export_dir).join("surface.ts");
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&surface)
        .unwrap_or_else(|error| panic!("cannot open {}: {error}", surface.display()));
    use std::io::Write as _;
    writeln!(
        file,
        "\n/** The protocol version this client states in its hello frame. */\nexport const PROTOCOL_VERSION = {};\n\n/** Stable error token emitted when a native desktop-app action yields to User activity. */\nexport const USER_ACTIVE_ERROR_CODE = {:?};",
        neha::surface::PROTOCOL_VERSION,
        neha::computer::USER_ACTIVE_ERROR_CODE,
    )
    .unwrap_or_else(|error| panic!("cannot write {}: {error}", surface.display()));

    // The event data union and the event's envelope are exported separately, so
    // the client's one `RecordEvent` joins them here: every kind's payload is
    // decided by the tag the union carries.
    let record = std::path::Path::new(&export_dir).join("record.ts");
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&record)
        .unwrap_or_else(|error| panic!("cannot open {}: {error}", record.display()));
    writeln!(
        file,
        "\n/** One recorded event, with the payload its kind decides. */\nexport type RecordEvent = Omit<Event, \"kind\" | \"data\"> & EventData;"
    )
    .unwrap_or_else(|error| panic!("cannot write {}: {error}", record.display()));

    // The command answers: every response type is exported beside the map that
    // names it, so the client reads one typed answer per command.
    let command_results = std::path::Path::new(&export_dir).join("commands.ts");
    macro_rules! export_command_results {
        ([$($args:tt)*] $($name:literal => $ty:ty),* $(,)?) => {
            export_command_results_inner! { $($args)*; $($name => $ty),* }
        };
    }
    macro_rules! export_command_results_inner {
        ($config:expr, $dir:expr; $($name:literal => $ty:ty),* $(,)?) => {{
            let mut pairs: Vec<(&'static str, String)> = Vec::new();
            $(
                match <$ty as TS>::export_all($config) {
                    // A list result is an `Array<T>` in the map; `T` is
                    // exported by the response helper list below.
                    Ok(()) | Err(ts_rs::ExportError::CannotBeExported(_)) => {}
                    Err(error) => {
                        panic!("cannot export the {} result {}: {error}", $name, stringify!($ty))
                    }
                }
                pairs.push(($name, <$ty as TS>::name($config)));
            )*
            write_command_result_map($dir, &command_results, &pairs);
        }};
    }
    neha_space_api::with_command_results!(export_command_results, &config, &export_dir);
    export_endpoints(&export_dir);
    // The generator's writer leaves a trailing space before an exported type's
    // body; the committed files carry none, so both sides of the check clean up
    // the same way instead of depending on the writer's spacing.
    trim_trailing_whitespace(&export_dir);
}

/// One route: its constant name, relative path pattern, and path parameters.
type EndpointRoute = (&'static str, &'static str, &'static [&'static str]);

/// Emit plain relative paths, not a second HTTP client. A single route can be
/// used by several methods, a navigation, or a WebSocket handshake. The same
/// table feeds the browser, Desktop, and Android clients so their paths cannot
/// drift apart.
fn export_endpoints(dir: &str) {
    macro_rules! paths {
        ($($name:ident $(, $build:ident($($arg:ident),+))? => $path:literal;)*) => {
            &[$((stringify!($name), $path, &[$($(stringify!($arg)),+)?] as &[&str])),*]
        };
    }

    let host: &[EndpointRoute] = neha_host_api::with_host_endpoints!(paths);
    let space: &[EndpointRoute] = neha_space_api::with_space_endpoints!(paths);
    let push_relay: &[EndpointRoute] = neha::with_push_relay_endpoints!(paths);
    let groups: [(&str, &[EndpointRoute]); 3] = [
        ("hostEndpoints", host),
        ("spaceEndpoints", space),
        ("pushRelayEndpoints", push_relay),
    ];

    write_typescript_endpoints(dir, &groups);
    let root = endpoint_root();
    write_desktop_endpoints(&root, &groups);
    write_android_endpoints(&root, &groups);
}

/// The committed client trees under the repository root. `NEHA_WIRE_ROOT`
/// lets `just wire-types` write the same files into a scratch directory.
fn endpoint_root() -> std::path::PathBuf {
    match std::env::var_os("NEHA_WIRE_ROOT") {
        Some(root) => std::path::PathBuf::from(root),
        None => std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("crates/neha-wire sits two levels below the repository root")
            .to_path_buf(),
    }
}

fn write_generated(path: &std::path::Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .unwrap_or_else(|error| panic!("cannot create {}: {error}", parent.display()));
    }
    std::fs::write(path, contents)
        .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
}

fn write_typescript_endpoints(dir: &str, groups: &[(&str, &[EndpointRoute])]) {
    let mut source = String::from("// Generated by neha-wire. Do not edit by hand.\n");
    for &(group, routes) in groups {
        source.push_str(&format!("\nexport const {group} = {{\n"));
        for &(key, path, params) in routes {
            let name = lower_camel_case(key);
            if params.is_empty() {
                source.push_str(&format!("  {name}: \"{path}\",\n"));
                continue;
            }
            let mut template = path.to_owned();
            let mut args = Vec::new();
            for param in params {
                let arg = lower_camel_case(param);
                args.push(format!("{arg}: string"));
                template = template.replace(
                    &format!("{{{param}}}"),
                    &format!("${{encodeURIComponent({arg})}}"),
                );
            }
            source.push_str(&format!(
                "  {name}: ({}) => `{template}`,\n",
                args.join(", ")
            ));
        }
        source.push_str("} as const;\n");
    }
    write_generated(&std::path::Path::new(dir).join("endpoints.ts"), &source);
}

fn write_desktop_endpoints(root: &std::path::Path, groups: &[(&str, &[EndpointRoute])]) {
    let mut source = String::from("// Generated by neha-wire. Do not edit by hand.\n");
    for &(group, routes) in groups {
        source.push_str(&format!("\nconst {group} = Object.freeze({{\n"));
        for &(key, path, params) in routes {
            let name = lower_camel_case(key);
            if params.is_empty() {
                source.push_str(&format!("  {name}: \"{path}\",\n"));
                continue;
            }
            let mut template = path.to_owned();
            let mut args = Vec::new();
            for param in params {
                let arg = lower_camel_case(param);
                args.push(arg.clone());
                template = template.replace(
                    &format!("{{{param}}}"),
                    &format!("${{encodeURIComponent({arg})}}"),
                );
            }
            if args.len() == 1 {
                source.push_str(&format!("  /** @param {{string}} {} */\n", args[0]));
            } else {
                source.push_str("  /**\n");
                for arg in &args {
                    source.push_str(&format!("   * @param {{string}} {arg}\n"));
                }
                source.push_str("   */\n");
            }
            source.push_str(&format!(
                "  {name}: ({}) => `{template}`,\n",
                args.join(", ")
            ));
        }
        source.push_str("});\n");
    }
    source.push_str(
        "\nmodule.exports = Object.freeze({ hostEndpoints, spaceEndpoints, pushRelayEndpoints });\n",
    );
    write_generated(
        &root.join("apps/desktop/src/generated/endpoints.js"),
        &source,
    );
}

fn write_android_endpoints(root: &std::path::Path, groups: &[(&str, &[EndpointRoute])]) {
    let mut source = String::from(concat!(
        "// Generated by neha-wire. Do not edit by hand.\n\n",
        "package ai.neha.android;\n\n",
        "import java.nio.charset.StandardCharsets;\n\n",
        "/**\n",
        " * Relative Host and Space paths shared by the Android shell and the server.\n",
        " * Callers pass raw path segments; each builder percent-encodes them as RFC 3986\n",
        " * path segments. Query strings and origins belong to the transport.\n",
        " */\n",
        "final class Endpoints {\n",
        "    private Endpoints() {}\n",
    ));
    for &(group, routes) in groups {
        let (doc, scope) = match group {
            "hostEndpoints" => ("Host routes.", "Host"),
            "spaceEndpoints" => ("Space routes.", "Space"),
            "pushRelayEndpoints" => (
                "Push Relay sub-routes relative to Host.PUSH_RELAY.",
                "PushRelay",
            ),
            other => panic!("unknown endpoint group {other}"),
        };
        source.push_str(&format!(
            "\n    /** {doc} */\n    static final class {scope} {{\n        private {scope}() {{}}\n"
        ));
        for &(key, path, _) in routes {
            source.push_str(&format!(
                "        static final String {key} = \"{path}\";\n"
            ));
        }
        for &(key, path, params) in routes {
            if params.is_empty() {
                continue;
            }
            let method = lower_camel_case(key);
            let args: Vec<String> = params
                .iter()
                .map(|param| format!("String {}", lower_camel_case(param)))
                .collect();
            source.push_str(&format!(
                "\n        /** Builds the {{@code {key}}} route from raw path segments. */\n        static String {method}({}) {{\n            return {};\n        }}\n",
                args.join(", "),
                java_path_expression(path, params),
            ));
        }
        source.push_str("    }\n");
    }
    source.push_str(JAVA_PATH_ENCODER);
    write_generated(
        &root.join("apps/android/android/app/src/main/java/ai/neha/android/Endpoints.java"),
        &source,
    );
}

fn java_path_expression(path: &str, params: &[&str]) -> String {
    let mut parts = Vec::new();
    let mut rest = path;
    for param in params {
        let marker = format!("{{{param}}}");
        let (before, after) = rest
            .split_once(&marker)
            .unwrap_or_else(|| panic!("route {path} has no {marker}"));
        if !before.is_empty() {
            parts.push(format!("\"{before}\""));
        }
        parts.push(format!("encodePathSegment({})", lower_camel_case(param)));
        rest = after;
    }
    if !rest.is_empty() {
        parts.push(format!("\"{rest}\""));
    }
    parts.join(" + ")
}

const JAVA_PATH_ENCODER: &str = r#"
    private static final char[] HEX = "0123456789ABCDEF".toCharArray();

    /**
     * Percent-encodes one raw path segment as RFC 3986 requires, leaving only
     * the unreserved characters ({@code A-Z}, {@code a-z}, {@code 0-9},
     * {@code -}, {@code .}, {@code _}, {@code ~}). A space becomes
     * {@code %20}, never {@code +}, and a slash is encoded.
     */
    private static String encodePathSegment(String value) {
        byte[] bytes = value.getBytes(StandardCharsets.UTF_8);
        StringBuilder encoded = new StringBuilder(bytes.length);
        for (byte byteValue : bytes) {
            int c = byteValue & 0xFF;
            if ((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9')
                    || c == '-' || c == '.' || c == '_' || c == '~') {
                encoded.append((char) c);
            } else {
                encoded.append('%').append(HEX[c >> 4]).append(HEX[c & 0x0F]);
            }
        }
        return encoded.toString();
    }
}
"#;

fn lower_camel_case(name: &str) -> String {
    let mut result = String::new();
    for word in name.split('_') {
        let mut word = word.to_ascii_lowercase();
        if !result.is_empty() {
            word[..1].make_ascii_uppercase();
        }
        result.push_str(&word);
    }
    result
}

/// Rewrites every generated file without line-ending whitespace.
fn trim_trailing_whitespace(dir: &str) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|error| panic!("cannot read {dir}: {error}"));
    for entry in entries {
        let path = entry
            .unwrap_or_else(|error| panic!("cannot read {dir}: {error}"))
            .path();
        let Some(contents) = std::fs::read_to_string(&path).ok() else {
            continue;
        };
        let trimmed: String = contents
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        if trimmed != contents {
            std::fs::write(&path, trimmed)
                .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
        }
    }
}

/// Writes the `CommandResultMap` type into `commands.ts` and imports the
/// generated types the map names but the file does not declare.
fn write_command_result_map(dir: &str, path: &std::path::Path, pairs: &[(&str, String)]) {
    use std::io::Write as _;

    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap_or_else(|error| panic!("cannot open {}: {error}", path.display()));
    writeln!(
        file,
        "\n/** The answer type of every command, keyed by the command's `name`. */\nexport type CommandResultMap = {{"
    )
    .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
    for (name, result) in pairs {
        writeln!(file, "  {name}: {result};")
            .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
    }
    writeln!(file, "}};")
        .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
    drop(file);

    let contents = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let mut declared = std::collections::BTreeSet::new();
    let mut exports: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("cannot read {dir}: {error}"))
        .flatten()
    {
        let file_path = entry.path();
        if file_path
            .extension()
            .and_then(|extension| extension.to_str())
            != Some("ts")
        {
            continue;
        }
        let name = file_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap();
        let text = std::fs::read_to_string(&file_path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", file_path.display()));
        for exported in exported_names(&text) {
            if name == "commands" {
                declared.insert(exported);
            } else {
                exports.insert(exported, name.to_owned());
            }
        }
    }
    let used = type_names(&contents);
    let mut imported: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for line in contents.lines() {
        let line = line.trim_start();
        let Some(rest) = line.strip_prefix("import type { ") else {
            continue;
        };
        let Some((names, _)) = rest.split_once(" } from") else {
            continue;
        };
        imported.extend(names.split(',').map(|name| name.trim().to_owned()));
    }
    let mut missing: std::collections::BTreeMap<&str, Vec<String>> =
        std::collections::BTreeMap::new();
    for name in used {
        if declared.contains(&name) || imported.contains(&name) {
            continue;
        }
        if let Some(file) = exports.get(&name) {
            missing.entry(file.as_str()).or_default().push(name);
        }
    }
    if missing.is_empty() {
        return;
    }
    let mut imports = String::new();
    for (file, mut names) in missing {
        names.sort_unstable();
        names.dedup();
        imports.push_str(&format!(
            "import type {{ {} }} from \"./{file}\";\n",
            names.join(", ")
        ));
    }
    // Add the imports after the generator's header line, before the map.
    let header = "// This file was generated by [ts-rs](https://github.com/Aleph-Alpha/ts-rs). Do not edit this file manually.\n";
    let updated = contents.replacen(header, &format!("{header}{imports}"), 1);
    std::fs::write(path, updated)
        .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
}

/// The names a generated TypeScript file exports as types.
fn exported_names(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in source.lines() {
        let line = line.trim_start();
        let rest = line
            .strip_prefix("export type ")
            .or_else(|| line.strip_prefix("export interface "))
            .or_else(|| line.strip_prefix("export enum "));
        let Some(rest) = rest else { continue };
        let name: String = rest
            .chars()
            .take_while(|character| character.is_alphanumeric() || *character == '_')
            .collect();
        if !name.is_empty() {
            names.push(name);
        }
    }
    names
}

/// The type names one `CommandResultMap` uses, without primitives.
fn type_names(source: &str) -> Vec<String> {
    let start = source
        .find("export type CommandResultMap")
        .unwrap_or(source.len());
    let mut names = Vec::new();
    let mut current = String::new();
    for character in source[start..].chars() {
        if character.is_alphanumeric() || character == '_' {
            current.push(character);
        } else if !current.is_empty() {
            names.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        names.push(current);
    }
    names
        .into_iter()
        .filter(|name| {
            !matches!(
                name.as_str(),
                "export"
                    | "type"
                    | "CommandResultMap"
                    | "string"
                    | "number"
                    | "boolean"
                    | "unknown"
                    | "null"
                    | "undefined"
                    | "never"
                    | "any"
                    | "Array"
                    | "Record"
                    | "ReadonlyArray"
                    | "bigint"
            )
        })
        .collect()
}
