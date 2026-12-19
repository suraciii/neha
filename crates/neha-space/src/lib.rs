//! The Space's home directory and its Record.
//!
//! A Space keeps one home directory and one Record behind the storage seam:
//! SQLite for Local and Standalone deployments, or PostgreSQL for Cluster
//! deployments and optionally for Standalone ones. The Record is its source of
//! truth, and every change enters it as an event whose sequence number is the
//! cursor a reader resumes from.

// Tier 1 (base): Space infrastructure, Record/state facades, storage, seams, locks, and observability.
mod audience;
pub mod auth_state;
pub(crate) mod authority;
pub mod blobs;
#[doc(hidden)]
pub mod clock;
pub(crate) mod commit;
pub mod config;
pub(crate) mod credentials;
#[doc(hidden)]
pub mod crypto;
#[doc(hidden)]
pub mod db;
pub(crate) mod deployment;
pub mod diagnostics;
pub(crate) mod error;
pub mod home;
pub mod identity;
pub mod kek;
pub(crate) mod legacy;
mod local;
pub(crate) mod locks;
pub mod metrics;
pub(crate) use neha_net::net;
mod ownership;
#[cfg(feature = "postgres")]
#[doc(hidden)]
pub mod postgres;
#[doc(hidden)]
pub mod presence;
pub(crate) mod projection;
#[doc(hidden)]
pub mod proxy;
pub(crate) mod push;
pub mod schema;
pub mod seam;
mod search;
pub mod secrets;
#[doc(hidden)]
pub mod space_backend;
pub(crate) mod space_tasks;
pub mod state;
pub mod store;
mod store_error;
#[cfg(test)]
pub(crate) mod test_fake_s3;
pub mod ticket;
pub mod transfer;
#[doc(hidden)]
pub mod transport;

// Tier 2 (subsystems): stateful Space runtime subsystems and external protocol bridges.
pub mod billing;
pub use neha_mcp::builtin_plugins;
pub mod channel;
pub mod compute_meter;
pub(crate) mod computer;
pub mod computer_link;
mod conversation;
pub mod mcp {
    pub use neha_mcp::mcp::*;

    mod auth;
    pub(crate) use auth::anonymous_requires_sign_in;
    mod refresh;
    pub(crate) use refresh::{
        McpCredentialError, ResolvedMcpCredential, refresh_after_rejection, resolve_mcp_bearer,
    };
}
#[cfg(feature = "postgres")]
#[doc(hidden)]
pub mod migration;
pub mod model;
pub use model::catalog;
pub use neha_mcp::discovery;
pub use neha_mcp::oauth;
pub(crate) use neha_mcp::package_index;
pub use neha_mcp::plugins;
pub use neha_mcp::public_directory;
pub mod remote;
pub mod screens;
pub(crate) mod ssh;
mod vision;
mod wait_window;
pub use neha_mcp::skills;
pub use neha_mcp::stdio;
pub mod workers;

// Tier 3 (app): cross-context coordination, command handlers, HTTP/WebSocket delivery, and isolated leaves.
pub(crate) mod assist_llm;
pub mod commands;
mod dispatch;
mod page_preview;
pub mod server;
mod space;
// Isolated Tier 3 leaves: no imports from sibling Tier 3 modules (enforced by scripts/check_arch.py).
mod board;
mod vault;

pub use config::{
    AddressMode, AuthConfig, Config, ConfigError, DatabasePlan, DeploymentMode, DeploymentPlan,
    DeploymentPolicy, ExternalProvider, ExternalProviderKind, PrivateRoots, S3Storage,
    SecurityPolicy, SpaceConfig, Storage, UxMode, WorkerPlan, default_space_quota_from_env,
    deployment_auth, outbound_allowlist_from_env, outbound_proxy_from_env,
    private_endpoints_override_from_env, validate_startup_config,
    validate_startup_config_with_resources,
};
pub use deployment::invalidate_restored_credentials;
pub use home::{
    DATABASE_FILE as SPACE_DATABASE_FILE, Home, HomeError, HomeLock, HomeLockError, SCHEMA_VERSION,
};
pub use identity::{Account, Identity, IdentityError};
pub use secrets::{Secrets, SecretsError};
pub use server::{
    SPACE_EXPORT_HOST_SCHEMA_VERSION, ServerError, SpaceServer, Startup, prepare_start, start,
    start_with_ui, start_with_ui_prepared, start_with_ui_public,
};
#[cfg(feature = "test-support")]
pub use server::{start_with_clock, start_with_worker_config};
pub use space::{HostedSpace, OpeningSpace, Running, UnloadMode, UnloadOutcome};
pub use state::{
    BotUsage, BotView, ChatListEntry, ChatStatus, ChatView, ComputerView, FileView,
    HotControlState, MessageView, ModelView, ProviderView, RunStatus, RunView, SharedState,
    SpaceDirectoryCache, State, StateRef, UserView,
};
pub use store::{AppendRequest, AppendResult, EventPage, Projection, Store, StoreError};

/// What the integration tests need from inside the crate.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    pub use super::commands::test_support as commands;
    pub use super::identity::test_support as identity;
    pub use super::server::test_support as server;
    pub use super::ssh::mock::test_support as ssh;
    pub use neha_bot::automation::pause_check_handoff_for_test;

    /// Returns the peak number of concurrent fenced socket waits observed.
    pub fn fenced_socket_wait_peak_for_test() -> usize {
        super::space::fenced_socket_wait_peak_for_test()
    }

    /// Clears the fenced socket wait peak for a fresh test observation.
    pub fn reset_fenced_socket_wait_peak_for_test() {
        super::space::reset_fenced_socket_wait_peak_for_test();
    }

    /// The entity/projection writer manifest a current Space signs.
    ///
    /// Migration tests assert that a rebuilt Space keeps the same contract
    /// instead of duplicating the version literal.
    pub fn manifest_version() -> &'static str {
        super::projection::HOT_STATE_MANIFEST_VERSION
    }

    /// The composed-write seams a lost-finish test pauses between.
    pub mod management {
        use std::sync::Arc;

        use neha::id::Id;
        use tokio::sync::Notify;

        /// Pauses a Bot's next Local Computer claim after its add step
        /// committed and before its optional rename step.
        pub fn pause_after_add_for_test(bot: Id) -> (Arc<Notify>, Arc<Notify>) {
            super::super::commands::management::management_pause::pause_after_add_for_test(bot)
        }

        /// Pauses a Bot's next SSH Computer create after its authenticated
        /// probe and before it takes the management and approvals locks.
        pub fn pause_after_ssh_probe_for_test(bot: Id) -> (Arc<Notify>, Arc<Notify>) {
            super::super::commands::management::management_pause::pause_after_ssh_probe_for_test(
                bot,
            )
        }

        /// Pauses a Bot's next composed write after its steps committed and
        /// before its composite answer records.
        pub fn pause_after_steps_for_test(bot: Id) -> (Arc<Notify>, Arc<Notify>) {
            super::super::commands::management::management_pause::pause_after_steps_for_test(bot)
        }

        /// Pauses a Bot's next composed write after its composite answer
        /// records.
        pub fn pause_after_record_for_test(bot: Id) -> (Arc<Notify>, Arc<Notify>) {
            super::super::commands::management::management_pause::pause_after_record_for_test(bot)
        }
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
        neha_bot::run::journal::subagent_pause::pause_for_test(bot)
    }

    /// Returns whether a replayed projection still marks one Run tainted.
    ///
    /// The live flag is not part of the record; a restart test replays the
    /// record into a fresh [`super::state::State`] and asks this rule. The
    /// record is the second source a consumed child that left Hot needs.
    pub async fn run_tainted(
        store: &dyn super::store::RecordBackend,
        state: &super::state::State,
        run: neha::id::Id,
    ) -> bool {
        neha_bot::run::auto_review::run_tainted_with(&store.reader(), state, run).await
    }

    /// The clock and startup-gate seams used by expiry tests.
    pub mod expiry {
        use std::sync::Arc;

        use neha::id::Id;
        use tokio::sync::Notify;

        pub use super::super::clock::{Clock, ManualClock};

        pub fn force_startup_expiry_for_test(space: Id, bot: Id) {
            neha_bot::expiry::force_startup_expiry_for_test(space, bot);
        }

        pub fn force_watcher_enqueue_for_test(space: Id, bot: Id) {
            neha_bot::expiry::force_watcher_enqueue_for_test(space, bot);
        }

        pub fn pause_startup_enqueue_for_test(space: Id) -> (Arc<Notify>, Arc<Notify>) {
            neha_bot::expiry::pause_startup_enqueue_for_test(space)
        }

        pub fn pause_watcher_enqueue_for_test(space: Id) -> (Arc<Notify>, Arc<Notify>) {
            neha_bot::expiry::pause_watcher_enqueue_for_test(space)
        }

        pub fn startup_enqueues_for_test(space: Id) -> Vec<Id> {
            neha_bot::expiry::startup_enqueues_for_test(space)
        }

        pub fn watcher_enqueues_for_test(space: Id) -> Vec<Id> {
            neha_bot::expiry::watcher_enqueues_for_test(space)
        }
    }

    /// Startup-gate seams used by Standing Work automation tests.
    pub mod automation {
        use std::sync::Arc;

        use neha::id::Id;
        use tokio::sync::Notify;

        pub fn force_startup_wake_for_test(space: Id, bot: Id) {
            super::super::commands::standing_loop::force_startup_wake_for_test(space, bot);
        }

        pub fn pause_startup_wake_for_test(space: Id) -> (Arc<Notify>, Arc<Notify>) {
            super::super::commands::standing_loop::pause_startup_wake_for_test(space)
        }

        pub fn startup_wakes_for_test(space: Id) -> Vec<Id> {
            super::super::commands::standing_loop::startup_wakes_for_test(space)
        }
    }

    /// Shared HTTP pool test inspection helpers.
    pub mod transport {
        use std::sync::Arc;

        pub fn model_http(transport: &crate::transport::SharedTransport) -> &Arc<reqwest::Client> {
            transport.model_http_for_test()
        }

        pub fn catalog_http(
            transport: &crate::transport::SharedTransport,
        ) -> &Arc<reqwest::Client> {
            transport.catalog_http_for_test()
        }

        pub fn model_post(
            transport: &crate::transport::SharedTransport,
            url: &str,
        ) -> Result<reqwest::RequestBuilder, crate::model::ModelError> {
            transport.model_client().post(url)
        }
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
        pub use super::super::postgres::cluster::ClusterNode;
        pub use super::super::postgres::cluster::{
            bump_fencing_token, due_wakeups_in, expire_pod_for_test, fencing_token_for_test,
            lease_for_test, next_wakeup, try_wake_scanner_lock,
        };
        pub use super::super::postgres::{
            control_pool_from, test_admin_pool, test_database_url, test_pool,
        };
        pub use super::super::schema::{
            RETIRED_V39_TABLES, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES,
            V44_TABLES, V45_TABLES,
        };

        /// Exercises Space credential invalidation inside an existing PostgreSQL transaction.
        pub async fn invalidate_restored_credentials_in_for_test(
            transaction: &mut sqlx::PgConnection,
            space_id: neha::id::Id,
        ) -> Result<(), crate::StoreError> {
            crate::store::postgres::PostgresStore::invalidate_restored_credentials_in(
                transaction,
                space_id,
            )
            .await
            .map_err(Into::into)
        }

        /// Opens a PostgreSQL Space store, writes one secret, and closes it.
        pub async fn seed_space_secret_for_test(
            pool: &sqlx::PgPool,
            space_id: neha::id::Id,
            name: String,
            ciphertext: Vec<u8>,
        ) -> Result<(), crate::StoreError> {
            let store = crate::store::postgres::PostgresStore::open(pool.clone(), space_id)
                .await
                .map_err(crate::StoreError::from)?;
            store
                .put_secret(name, ciphertext)
                .await
                .map_err(crate::StoreError::from)?;
            store.close().await.map_err(crate::StoreError::from)
        }

        /// Purges one cold Space's PostgreSQL rows and leaves its lease tombstone.
        pub async fn purge_space_for_test(
            pool: &sqlx::PgPool,
            space_id: neha::id::Id,
        ) -> Result<(), crate::StoreError> {
            crate::store::postgres::purge(pool, space_id)
                .await
                .map_err(Into::into)
        }

        /// Returns every table cleared by a cold-Space PostgreSQL purge.
        pub fn purge_tables_for_test() -> impl Iterator<Item = &'static str> {
            crate::store::postgres::purge_tables()
        }
    }

    /// The monotonic clock seam used by desktop presence tests.
    pub mod presence {
        pub use super::super::presence::{Clock, ManualClock, NoticeKind};
    }
}

#[cfg(test)]
mod formal_models;
