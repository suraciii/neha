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
        neha::record::ApprovalReason,
        neha::record::ApprovalScope,
        neha::record::ApprovalRequested,
        neha::record::Author,
        neha::record::BotAccess,
        neha::record::BotAccessChanged,
        neha::record::BotCreated,
        neha::record::BotMoved,
        neha::record::BotRenamed,
        neha::record::BotUpdated,
        neha::record::CardData,
        neha::record::Caution,
        neha::record::ChatCreated,
        neha::record::Compacted,
        neha::record::ComputerCreated,
        neha::record::ComputerSharing,
        neha::record::ComputerUpdated,
        neha::record::ComputerRenamed,
        neha::record::ComputerDeleted,
        neha::record::Event,
        neha::record::EventKind,
        neha::record::FileAdded,
        neha::record::MemoryAdded,
        neha::record::MemoryAnswered,
        neha::record::MemoryRemoved,
        neha::record::MessageAdded,
        neha::record::McpScope,
        neha::record::ModelData,
        neha::record::PlanEntry,
        neha::record::PlanState,
        neha::record::ProviderAdded,
        neha::record::ProviderModelsUpdated,
        neha::record::RecordedCall,
        neha::record::RuleAdded,
        neha::record::RuleEffect,
        neha::record::RuleRemoved,
        neha::record::RunAccess,
        neha::record::RunContext,
        neha::record::RunFinished,
        neha::record::RunPlanned,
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
        neha::record::SpaceUpdated,
        neha::record::SpaceQuotasUpdated,
        neha::record::TakeoverAnswer,
        neha::record::UserJoined,
        neha::record::UserUpdated,
        neha::record::UserTransferred,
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
        neha::surface::BotSharing,
        neha::surface::BotUpdate,
        neha::surface::ComputerCreate,
        neha::surface::ComputerUpdate,
        neha::surface::ClientFrame,
        neha::surface::CommandCall,
        neha::surface::FileSummary,
        neha::surface::McpAdd,
        neha::surface::McpSignInStart,
        neha::surface::MessageSend,
        neha::surface::SkillAdd,
        neha::surface::SkillAddScript,
        neha::surface::ModelSpec,
        neha::surface::ProviderAdd,
        neha::surface::ProviderConnect,
        neha::surface::ProviderProtocol,
        neha::surface::Search,
        neha::surface::SearchGroup,
        neha::surface::SearchKind,
        neha::surface::SearchResult,
        neha::surface::SearchResults,
        neha::surface::ServerFrame,
        neha::surface::Thinking,
        neha::surface::ThinkingApi,
        neha::surface::ThinkingLevel,
        neha::surface::ThinkingLevelInput,
        neha::surface::ThinkingOption,
        neha::surface::VaultSet,
        neha::surface::VaultUpdate,
        // The rest of the shared vocabulary.
        neha::error::ErrorCode,
        neha::usage::Usage,
        // The Space's projections.
        neha_space::catalog::CatalogRefresh,
        neha_space::catalog::CatalogStatus,
        neha_space::plugins::PackageServerView,
        neha_space::plugins::PackageSkillView,
        neha_space::plugins::PackageView,
        neha_space::plugin_index::IndexEntryView,
        neha_space::plugin_index::PackageBrowseView,
        neha_space::plugin_index::PackageIndexView,
        neha_space::identity::Account,
        neha_space::state::ActionView,
        neha_space::state::ApprovalView,
        neha_space::state::BotView,
        neha_space::state::ChatStatus,
        neha_space::state::ChatView,
        neha_space::state::ComputerView,
        neha_space::state::CreatedInvitation,
        neha_space::state::InvitationView,
        neha_space::state::MemoryView,
        neha_space::state::MessageView,
        neha_space::state::ModelView,
        neha_space::state::PlanProgress,
        neha_space::state::ProviderView,
        neha_space::state::RuleView,
        neha_space::state::RunView,
        neha_space::state::RunWaitView,
        neha_space::state::SessionView,
        neha_space::state::StepView,
        neha_space::state::UserView,
    );
}
