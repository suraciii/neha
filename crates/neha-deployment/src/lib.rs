//! The Deployment runtime: live Space lifecycle, multi-Space chat channel
//! hosting, offline SQLite-to-PostgreSQL migration, and the joint Host + Space
//! PostgreSQL schema.
//!
//! This crate sits above the Control Plane in [`neha_host`] and the Space
//! runtime in [`neha_space`]. It owns every adapter that spans both: a
//! [`Hosting`] runtime opens and supervises Spaces, drives the Control Plane
//! through its public seams, and migrates or initializes the two schemas in one
//! owner transaction.

pub(crate) mod channel;
#[cfg(feature = "postgres")]
pub mod migrate;
#[cfg(feature = "postgres")]
pub mod postgres;
pub(crate) mod runtime;

// `gateway-tests` activates this dependency only for the integration test
// target; reference it from the library target so Cargo's unused-dependency
// manifest lint recognizes it as intentional.
#[cfg(feature = "gateway-tests")]
use neha_gateway as _;

#[cfg(test)]
mod tests;

pub use runtime::{
    DeploymentRuntime, DirectOptions, DrainPolicy, Hosting, RunningHosting, local_domain,
    validate_cluster_single_origin_origin,
};

#[cfg(feature = "postgres")]
pub use migrate::{MigrationError, MigrationReport, migrate_database};
#[cfg(feature = "postgres")]
pub use postgres::{SchemaMigration, SchemaMigrationReport, migrate_schema};

/// What integration tests need from inside `neha-deployment`.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    pub use super::runtime::UnfreezeTimeoutHold;
    pub use super::runtime::test_support as hosting;

    /// PostgreSQL fixtures covering both Space and Host schemas.
    #[cfg(feature = "postgres")]
    pub mod postgres {
        pub use neha_host::HOST_SCHEMA_VERSION;
        pub use neha_record_sql::postgres::schema::{
            OLDEST_MIGRATABLE_SPACE_VERSION, OLDEST_SUPPORTED_SPACE_VERSION,
        };
        pub use neha_space::test_support::postgres::{
            ClusterNode, RETIRED_V39_TABLES, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES,
            V40_TABLES, bump_fencing_token, due_wakeups_in, expire_pod_for_test,
            fencing_token_for_test, lease_for_test, next_wakeup, try_wake_scanner_lock,
        };

        pub use super::super::postgres::{
            control_pool_from, test_admin_pool, test_database_url, test_pool as test_pool_isolated,
            test_pool_in_schema as test_pool, test_pool_shared, test_pool_shared_host,
        };
    }
}
