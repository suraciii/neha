//! Writes the client's wire types from the Rust definitions.
//!
//! `just wire-types` runs this into a fresh directory and diffs it against the
//! committed one, so a removed type cannot leave a stale file behind. One
//! process exports every type: a test binary per crate would export each
//! type's dependencies too, and the second crate's run would truncate the
//! first crate's file with only the types it could see.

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
        neha::record::ApprovalDecided,
        neha::record::ApprovalExpired,
        neha::record::ApprovalReason,
        neha::record::ApprovalScope,
        neha::record::ApprovalRequested,
        neha::record::Author,
        neha::record::BotAccess,
        neha::record::BotAccessChanged,
        neha::record::BotCreated,
        neha::record::BotDeleted,
        neha::record::BotMoved,
        neha::record::BotRenamed,
        neha::record::BotUpdated,
        neha::record::CardData,
        neha::record::AppContextEntry,
        neha::record::AutomationRef,
        neha::record::Caution,
        neha::record::ChatCreated,
        neha::record::Compacted,
        neha::record::ComputerCreated,
        neha::record::ComputerSharing,
        neha::record::ComputerUpdated,
        neha::record::CredentialExpired,
        neha::record::ComputerRenamed,
        neha::record::ComputerDeleted,
        neha::record::ComputerGrantAdded,
        neha::record::ComputerGrantRemoved,
        neha::record::Event,
        neha::record::EventData,
        neha::record::EventKind,
        neha::folder::PathStyle,
        neha::record::FileAdded,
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
        neha::record::InFlightMode,
        neha::record::GroupMemberRemoved,
        neha::record::GroupStateChanged,
        neha::record::GroupBoardSet,
        neha::record::GroupCanvasSaved,
        neha::record::TaskCreated,
        neha::record::TaskUpdated,
        neha::record::TaskStateChanged,
        neha::record::TaskState,
        neha::record::BoardCreated,
        neha::record::BoardUpdated,
        neha::record::BoardDeleted,
        neha::record::Handoff,
        neha::record::MemoryAdded,
        neha::record::MemoryAnswered,
        neha::record::MemoryRemoved,
        neha::record::MessageAdded,
        neha::record::NotificationMuted,
        neha::record::NotificationScope,
        neha::record::McpScope,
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
        neha::record::ProviderAdded,
        neha::record::ProviderKeyReplaced,
        neha::record::ProviderUpdated,
        neha::record::ProviderModelsUpdated,
        neha::record::ProviderRemoved,
        neha::record::QuestionDecided,
        neha::record::QuestionDecision,
        neha::record::QuestionExpired,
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
        neha::record::RunStep,
        neha::record::RunWaitReason,
        neha::record::RunWaiting,
        neha::record::SkippedCall,
        neha::record::ScreenControl,
        neha::record::ScreenControlAction,
        neha::record::ShellOutput,
        neha::record::SpaceUpdated,
        neha::record::SpaceQuotasUpdated,
        neha::record::StandingDaily,
        neha::record::StandingMonthly,
        neha::record::StandingOutcome,
        neha::record::StandingSchedule,
        neha::record::StandingSkipReason,
        neha::record::StandingTrigger,
        neha::record::StandingWatch,
        neha::record::StandingWeekday,
        neha::record::StandingWeekly,
        neha::record::StandingWorkAdded,
        neha::record::StandingWorkAutoPaused,
        neha::record::StandingWorkFingerprint,
        neha::record::StandingWorkFired,
        neha::record::StandingWorkRemoved,
        neha::record::StandingWorkStopped,
        neha::record::StandingWorkUpdate,
        neha::record::TakeoverAnswer,
        neha::record::ApprovalMode,
        neha::record::UserApprovalMode,
        neha::record::UserInFlightMode,
        neha::record::UserPrimaryBotSet,
        neha::record::UserJoined,
        neha::record::UserUpdated,
        neha::record::UserTransferred,
        neha::record::UserRemoved,
        neha::record::InvitationChanged,
        neha::record::PageTransferred,
        neha::record::PageArchived,
        neha::record::SubagentAnswered,
        neha::record::SkillAdded,
        neha::record::SkillUpdated,
        neha::record::SkillRemoved,
        neha::record::BotSkillEnabled,
        neha::record::BotSkillDisabled,
        neha::record::McpServerAdded,
        neha::record::McpServerUpdated,
        neha::record::McpServerRemoved,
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
        neha::record::VaultAnswered,
        neha::record::VaultDeclined,
        neha::record::VaultRemoved,
        neha::record::VaultRequested,
        neha::record::VaultSaved,
        neha::record::VaultUpdated,
        neha::record::VaultUsed,
        // The identity vocabulary.
        neha::role::Role,
        // The memory vocabulary.
        neha::memory::MemoryKind,
        neha::memory::MemoryScope,
        neha::memory::MemorySourceKind,
        // The Vault vocabulary.
        neha::vault::VaultBots,
        neha::vault::VaultKind,
        // The command surface.
        neha::surface::BotCreate,
        neha::surface::BotPicture,
        neha::surface::BotPictureColour,
        neha::surface::BotPictureShape,
        neha::surface::BotResponseMode,
        neha::surface::BotSharing,
        neha::surface::BotUpdate,
        neha::surface::ComputerCreate,
        neha::surface::ComputerUpdate,
        neha::surface::ClientFrame,
        neha::surface::CommandCall,
        neha::surface::FileSummary,
        neha::surface::GroupCreate,
        neha::surface::McpAdd,
        neha::surface::McpAppCall,
        neha::surface::McpAppResource,
        neha::surface::McpSignInStart,
        neha::surface::MessageSend,
        neha::surface::DispatchTarget,
        neha::surface::MessageSendResult,
        neha::surface::PageLibraryView,
        neha::surface::PageSummary,
        neha::surface::PageView,
        neha::surface::SkillAdd,
        neha::surface::SkillAddScript,
        neha::surface::SkillUpdate,
        neha::surface::ModelSpec,
        neha::surface::ModelOverrides,
        neha::surface::ModelFieldSources,
        neha::surface::ThinkingOverride,
        neha::surface::ModelOverrideField,
        neha::surface::ModelSource,
        neha::surface::ProviderDiscoveryMode,
        neha::surface::ModelDeclaration,
        neha::surface::ProviderAdd,
        neha::surface::ProviderConnect,
        neha::surface::ProviderEdit,
        neha::surface::ProviderPreview,
        neha::surface::ProviderTest,
        neha::surface::ModelSet,
        neha::surface::ModelSetEnabled,
        neha::surface::ProviderUpdate,
        neha::surface::ProviderProtocol,
        neha::surface::ActionDetail,
        neha::surface::RunItemDetail,
        neha::surface::RunItemDetailResult,
        neha::surface::RunItemTarget,
        neha::surface::RunList,
        neha::surface::RunListItem,
        neha::surface::RunListResult,
        neha::surface::RunSummary,
        neha::surface::RunSummaryAction,
        neha::surface::RunSummaryActionCount,
        neha::surface::RunTrace,
        neha::surface::RunTraceResult,
        neha::surface::Search,
        neha::surface::SearchGroup,
        neha::surface::SearchKind,
        neha::surface::SearchResult,
        neha::surface::SearchResults,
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
        neha::surface::VaultSet,
        neha::surface::VaultUpdate,
        // Usage, billing, and quota wire types.
        neha::usage::ProviderScope,
        neha::usage::PricingStatus,
        neha::usage::UsageCallKind,
        neha::usage::UsageKindFilter,
        neha::usage::ComputerUsageRow,
        neha::usage::TierPricing,
        neha::usage::ModelPricing,
        neha::surface::UsageQueryScope,
        neha::surface::UsagePeriod,
        neha::surface::UsageSummaryRequest,
        neha::surface::MemberQuotaMode,
        neha::surface::MemberQuotaStatus,
        neha::surface::SpaceCreditSummary,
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
        neha::usage::Usage,
        // The Space's projections.
        neha_space::catalog::CatalogRefresh,
        neha_space::catalog::CatalogStatus,
        neha_space::plugins::PackageServerView,
        neha_space::plugins::PackageSkillView,
        neha_space::plugins::PackageView,
        neha_space::package_index::IndexEntryView,
        neha_space::package_index::PackageBrowseView,
        neha_space::package_index::PackageIndexView,
        neha_space::identity::Account,
        neha_space::state::ActionView,
        neha_space::state::ApprovalAudienceView,
        neha_space::state::ApprovalView,
        neha_space::state::BoardView,
        neha_space::state::BotView,
        neha_space::state::BotUsage,
        neha_space::state::BotTombstone,
        neha_space::state::ChatStatus,
        neha_space::state::ChatListEntry,
        neha_space::state::ChatView,
        neha_space::state::CanvasView,
        neha_space::state::ComputerAccess,
        neha_space::state::ComputerView,
        neha_space::state::PlatformPermission,
        neha_space::state::ConversationView,
        neha_space::state::GroupMemberView,
        neha_space::state::GroupRunSummary,
        neha_space::state::GroupView,
        neha_space::state::MemoryView,
        neha_space::state::MessageView,
        neha_space::state::ModelView,
        neha_space::state::PlanProgress,
        neha_space::state::ProviderView,
        neha_space::state::QuestionView,
        neha_space::state::RuleView,
        neha_space::state::RunView,
        neha_space::state::RunWaitView,
        neha_space::state::StandingWorkFireView,
        neha_space::state::StandingWorkView,
        neha_space::state::StepView,
        neha_space::state::ThreadReplyView,
        neha_space::state::TaskView,
        neha_space::state::SubagentView,
        neha_space::state::ThreadSummary,
        neha_space::state::ThreadView,
        neha_space::state::UserView,
        // The Control Plane's host DTOs.
        neha_space::config::RegistrationMode,
        neha_space::commands::plane::DepartureImpact,
        neha_space::hosting::AcceptInvitationResponse,
        neha_space::hosting::AdminAccountView,
        neha_space::hosting::AdminAccountsResponse,
        neha_space::hosting::AdminAddProviderRequest,
        neha_space::hosting::AdminBillingConfigPatch,
        neha_space::hosting::AdminCatalogResponse,
        neha_space::hosting::AdminCatalogVendor,
        neha_space::hosting::AdminCreditAdjustmentResponse,
        neha_space::hosting::AdminCreditBalanceView,
        neha_space::hosting::AdminCreditsOverview,
        neha_space::hosting::AdminModelDeclaration,
        neha_space::hosting::AdminModelUpdatedResponse,
        neha_space::hosting::AdminModelView,
        neha_space::hosting::AdminModelsResponse,
        neha_space::hosting::AdminPreviewModelView,
        neha_space::hosting::AdminPreviewModelsResponse,
        neha_space::hosting::AdminPreviewProviderRequest,
        neha_space::hosting::AdminProviderCreatedResponse,
        neha_space::hosting::AdminProviderView,
        neha_space::hosting::AdminProvidersResponse,
        neha_space::hosting::AdminSpaceCreditDetail,
        neha_space::hosting::AdminSpaceCreditRow,
        neha_space::hosting::AdminSpaceView,
        neha_space::hosting::AdminSpacesResponse,
        neha_space::hosting::AdminDailyUsage,
        neha_space::hosting::AdminComputerUsageRow,
        neha_space::hosting::AdminModelUsageRow,
        neha_space::hosting::AdminSpaceUsageRow,
        neha_space::hosting::AdminUsageSummary,
        neha_space::hosting::AdminUpdateModelRequest,
        neha_space::hosting::AdmissionSettings,
        neha_space::hosting::AuthenticatorSetup,
        neha_space::hosting::BillingConfigResponse,
        neha_space::hosting::BrowserConnectPolled,
        neha_space::hosting::BrowserConnectStart,
        neha_space::hosting::BrowserConnectStarted,
        neha_space::hosting::ConnectPairResponse,
        neha_space::hosting::ConnectPairState,
        neha_space::hosting::CreatedInvitation,
        neha_space::hosting::CreatedSpaceInvitation,
        neha_space::hosting::CreatedSpaceResponse,
        neha_space::hosting::DeploymentConfig,
        neha_space::hosting::DeviceApprovalResponse,
        neha_space::hosting::HostAccount,
        neha_space::hosting::HostDeploymentConfig,
        neha_space::hosting::HostInvitation,
        neha_space::hosting::HostMe,
        neha_space::hosting::HostSpace,
        neha_space::hosting::HostSpaceCreditGrant,
        neha_space::hosting::HostSpaceMemberView,
        neha_space::hosting::HostSpaceMembersResponse,
        neha_space::hosting::HostSpaceInvitation,
        neha_space::hosting::HostSpaceInvitationSummary,
        neha_space::hosting::InvitationsResponse,
        neha_space::hosting::MailTestResponse,
        neha_space::hosting::SessionView,
        neha_space::hosting::SpaceInvitationComplete,
        neha_space::hosting::SpaceInvitationInfo,
        neha_space::hosting::SpaceInvitationStatus,
        neha_space::hosting::SpaceInvitationsResponse,
        neha_space::hosting::SpaceView,
        neha_space::hosting::SpacesResponse,
        neha_space::hosting::UrlResponse,
        neha_space::passkey::PasskeyView,
        neha_space::server::SpaceDirectoryInvitation,
        neha_space::server::SpaceDirectoryInvitationCreated,
        // Response helpers named only through a list result in the map.
        neha_space::commands::responses::ApprovalCard,
        neha_space::commands::responses::ApprovalCardFull,
        neha_space::commands::responses::ApprovalScopeDisplay,
        neha_space::commands::responses::CatalogVendor,
        neha_space::commands::responses::InstalledPackage,
        neha_space::commands::responses::InstalledPackageServer,
        neha_space::commands::responses::InstalledPackageSkill,
        neha_space::commands::responses::McpConnectionReason,
        neha_space::commands::responses::McpCredentialKind,
        neha_space::commands::responses::McpServer,
        neha_space::commands::responses::Rule,
        neha_space::commands::responses::Skill,
        neha_space::state::StandingWorkFireView,
        neha_space::server::SpaceDirectoryMember,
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
        "\n/** The protocol version this client states in its hello frame. */\nexport const PROTOCOL_VERSION = {};",
        neha::surface::PROTOCOL_VERSION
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
    neha_space::with_command_results!(export_command_results, &config, &export_dir);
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
