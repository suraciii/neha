//! The Control Plane: Accounts, Host Sessions, passkeys, Authenticators,
//! Space directory, Deployment Providers, credits, and database migration.
//!
//! `neha-host` sits strictly above [`neha_space`]: it implements the narrow
//! Control Plane seams declared in [`neha_space::seam`] and manages Space
//! lifecycle without [`neha_space`] depending on `neha-host`, `neha-host-api`,
//! `webauthn-rs`, or `argon2`.

pub mod auth_state;
pub mod authenticator;
pub mod hosting;
#[cfg(feature = "postgres")]
pub mod migrate;
pub mod passkey;
pub(crate) mod password;
#[cfg(feature = "postgres")]
pub mod postgres;

/// Offline deployment migration entry points.
pub mod deployment {
    #[cfg(feature = "postgres")]
    pub use crate::migrate;
    pub use neha_space::deployment::invalidate_restored_credentials;
}

/// The Control Plane Host schema version this build writes.
pub const HOST_SCHEMA_VERSION: i64 = 12;

pub use neha_host_api::RegistrationMode;
pub use passkey::MAX_PASSKEYS;
pub use password::MIN_PASSWORD_BYTES;

#[cfg(feature = "postgres")]
pub use migrate::{MigrationError, MigrationReport, migrate_database};
#[cfg(feature = "postgres")]
pub use postgres::{SchemaMigration, SchemaMigrationReport, migrate_schema};

/// Reads `NEHA_REGISTRATION_MODE`; an unset value defaults to `invite_only`.
pub fn registration_mode_from_env() -> Result<RegistrationMode, neha_space::ConfigError> {
    let Some(value) = std::env::var_os("NEHA_REGISTRATION_MODE") else {
        return Ok(RegistrationMode::default());
    };
    let value = value.to_str().ok_or_else(|| {
        neha_space::ConfigError::Invalid("NEHA_REGISTRATION_MODE is not UTF-8".to_owned())
    })?;
    RegistrationMode::parse(value)
        .map_err(|message| neha_space::ConfigError::Invalid(message.to_owned()))
}

/// What integration tests need from inside `neha-host`.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    pub use super::authenticator::test_support as authenticator;
    pub use super::hosting::test_support as hosting;

    /// PostgreSQL fixtures covering both Space and Host schemas.
    #[cfg(feature = "postgres")]
    pub mod postgres {
        pub use crate::HOST_SCHEMA_VERSION;
        pub use crate::postgres::{
            control_pool_from, test_admin_pool, test_database_url, test_pool,
        };
        pub use neha_space::test_support::postgres::{
            ClusterNode, RETIRED_V39_TABLES, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES,
            V40_TABLES, bump_fencing_token, due_wakeups_in, expire_pod_for_test,
            fencing_token_for_test, lease_for_test, next_wakeup, try_wake_scanner_lock,
        };
    }

    /// Hashes a password with Argon2id for fixtures that seed a legacy account row.
    pub fn password_hash(password: &str) -> String {
        super::password::hash_password(password).expect("the test password hash")
    }
}
