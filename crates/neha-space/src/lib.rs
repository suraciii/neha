//! The Space's home directory and its Record.
//!
//! A Space keeps one home directory and one Record behind the storage seam:
//! SQLite for Local and Standalone deployments, or PostgreSQL for Cluster
//! deployments and optionally for Standalone ones. The Record is its source of
//! truth, and every change enters it as an event whose sequence number is the
//! cursor a reader resumes from.

// Tier 1 (shared): storage, projections, seams, locks, observability, and Space infrastructure.
mod audience;
pub mod auth_state;
mod authority;
pub mod blobs;
pub(crate) mod clock;
mod commit;
pub mod config;
mod credentials;
mod crypto;
pub mod diagnostics;
mod entities;
mod error;
pub mod home;
pub mod kek;
mod legacy;
mod local;
pub(crate) mod locks;
pub mod metrics;
mod ownership;
#[cfg(feature = "postgres")]
mod postgres;
mod presence;
mod projection;
mod proxy;
mod push;
pub mod schema;
pub mod seam;
mod search;
pub mod secrets;
mod space_backend;
mod space_tasks;
pub mod state;
pub mod store;
pub mod ticket;

// Tier 2 (upstream contexts): Messaging, Computer, Model access, Billing, Vault, and MCP/Plugins.
pub mod billing;
pub use neha_mcp::builtin_plugins;
pub mod compute_meter;
pub(crate) mod computer;
pub mod computer_link;
mod conversation;
pub mod mcp {
    pub use neha_mcp::mcp::*;

    mod refresh;
    pub(crate) use refresh::{
        McpCredentialError, ResolvedMcpCredential, refresh_after_rejection, resolve_mcp_bearer,
    };
}
pub mod model;
pub use model::catalog;
pub(crate) use neha_mcp::net;
pub use neha_mcp::oauth;
pub use neha_mcp::package_index;
pub use neha_mcp::plugins;
pub mod remote;
pub mod screens;
pub use neha_mcp::skills;
pub use neha_mcp::stdio;
mod vault;
pub mod workers;

// Tier 3 (Bot context): Bot loop adapter, Runs, Memory, Automations, and Approvals.
pub(crate) mod bot;

// Tier 4 (Board context): Board access rules and commit-time Task lifecycle reactor.
mod board;

// Tier 5 (app): cross-context coordination, command handlers, and HTTP/WebSocket delivery.
pub mod commands;
mod dispatch;
pub mod server;
mod space;

// Control Plane modules (extracted to `neha-host` in the next step).
pub mod authenticator;
mod deployment;
pub mod hosting;
pub mod identity;
pub mod passkey;

pub use neha_space_api::with_command_results;

/// The package index API under its former module path.
pub mod plugin_index {
    pub use crate::package_index::*;
}

#[cfg(test)]
mod plugin_index_alias_tests {
    #[test]
    fn the_legacy_module_path_keeps_the_package_index_api() {
        let cache: crate::plugin_index::PluginIndexCache =
            crate::package_index::PackageIndexCache::default();
        let _: crate::plugin_index::PackageIndexCache = cache;
        let _: crate::plugin_index::PackageBrowseView = crate::package_index::PackageBrowseView {
            indexes: Vec::new(),
            packages: Vec::new(),
            truncated: false,
        };
    }
}

pub use blobs::{Blobs, BlobsError};
pub use config::{
    AddressMode, Config, ConfigError, DeploymentMode, DeploymentPolicy, PrivateRoots,
    RegistrationMode, S3Storage, SecurityPolicy, SpaceConfig, Storage, UxMode,
    default_space_quota_from_env, private_endpoints_override_from_env, validate_startup_config,
    validate_startup_config_with_resources,
};
pub use deployment::invalidate_restored_credentials;
#[cfg(feature = "postgres")]
pub use deployment::migrate::{MigrationError, MigrationReport, migrate_database};
pub use home::{
    DATABASE_FILE as SPACE_DATABASE_FILE, Home, HomeError, HomeLock, HomeLockError, SCHEMA_VERSION,
};
pub use identity::{Account, Identity, IdentityError, MAX_PASSKEYS};
pub use model::{ChatMessage, ChatReply, ChatRole, ModelClient, ModelError, Usage};
#[cfg(feature = "postgres")]
pub use postgres::{SchemaMigration, SchemaMigrationReport, migrate_schema};
pub use secrets::{Secrets, SecretsError};
pub use server::{
    ServerError, SpaceServer, Startup, prepare_start, start, start_with_ui, start_with_ui_prepared,
    start_with_ui_public,
};
#[cfg(feature = "test-support")]
pub use server::{start_with_clock, start_with_worker_config};
pub use skills::{SkillDocument, SkillError};
pub use space::Running;
pub use state::{
    BotUsage, BotView, ChatListEntry, ChatStatus, ChatView, ComputerView, FileView,
    HotControlState, MessageView, ModelView, ProviderView, RunStatus, RunView, SharedState, State,
    StateRef, UserView,
};
pub use store::{AppendRequest, AppendResult, EventPage, Projection, Store, StoreError};

/// What the integration tests need from inside the crate.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    pub use super::authenticator::test_support as authenticator;
    pub use super::bot::automation::pause_check_handoff_for_test;
    pub use super::commands::test_support as commands;
    pub use super::hosting::test_support as hosting;
    pub use super::identity::test_support as identity;
    pub use super::server::test_support as server;

    /// The entity/projection writer manifest a current Space signs.
    ///
    /// Migration tests assert that a rebuilt Space keeps the same contract
    /// instead of duplicating the version literal.
    pub fn manifest_version() -> &'static str {
        super::projection::HOT_STATE_MANIFEST_VERSION
    }

    /// Installs a pause before one Bot's next Subagent tool call runs.
    ///
    /// The Model reply is already recorded when the pause is reached, so a
    /// restart test can stop the Space where `neha.subagent.answered` is still
    /// missing.
    pub fn pause_subagent_call_for_test(
        bot: neha::id::Id,
    ) -> (
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    ) {
        super::bot::run::journal::subagent_pause::pause_for_test(bot)
    }

    /// Returns whether a replayed projection still marks one Run tainted.
    ///
    /// The live flag is not part of the record; a restart test replays the
    /// store into a fresh [`super::state::State`] and asks this rule.
    pub fn run_tainted(state: &super::state::State, run: neha::id::Id) -> bool {
        state
            .runs
            .get(&run)
            .is_some_and(|view| super::bot::run::auto_review::run_tainted(state, view))
    }

    /// The clock seam used by expiry integration tests.
    pub mod expiry {
        pub use super::super::clock::{Clock, ManualClock};
    }

    pub mod legacy {
        pub use super::super::legacy::{fail_cleanup_for_test, reset_cleanup_failure_for_test};
    }

    pub mod store {
        pub fn fail_legacy_import_done_for_test(path: &std::path::Path) {
            super::super::store::Store::fail_legacy_import_done_for_test(path);
        }

        pub fn reset_legacy_import_done_for_test(path: &std::path::Path) {
            super::super::store::Store::reset_legacy_import_done_for_test(path);
        }
    }

    /// PostgreSQL fixtures and failure-injection clocks.
    #[cfg(feature = "postgres")]
    pub mod postgres {
        pub use super::super::hosting::store::SCHEMA_VERSION as HOST_SCHEMA_VERSION;
        pub use super::super::postgres::cluster::ClusterNode;
        pub use super::super::postgres::cluster::{
            bump_fencing_token, due_wakeups_in, expire_pod_for_test, fencing_token_for_test,
            lease_for_test, next_wakeup, try_wake_scanner_lock,
        };
        pub use super::super::postgres::{
            control_pool_from, test_admin_pool, test_database_url, test_pool,
        };
        pub use super::super::schema::{
            RETIRED_V39_TABLES, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES,
        };
    }

    /// The monotonic clock seam used by desktop presence tests.
    pub mod presence {
        pub use super::super::presence::{Clock, ManualClock, NoticeKind};
    }
}
