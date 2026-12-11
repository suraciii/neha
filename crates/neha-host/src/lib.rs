//! The Control Plane: Accounts, Host Sessions, passkeys, Authenticators,
//! Space directory, Deployment Providers, credits, and database migration.
//!
//! `neha-host` sits strictly above [`neha_space`]: it implements the narrow
//! Control Plane seams declared in [`neha_space::seam`] and manages Space
//! lifecycle without [`neha_space`] depending on `neha-host`, `neha-host-api`,
//! `webauthn-rs`, or `argon2`.

pub mod authenticator;
pub mod hosting;
#[cfg(feature = "postgres")]
pub mod migrate;
pub mod passkey;
pub(crate) mod password;

/// Offline deployment migration entry points.
pub mod deployment {
    #[cfg(feature = "postgres")]
    pub use crate::migrate;
    pub use neha_space::deployment::invalidate_restored_credentials;
}

pub use neha_host_api::RegistrationMode;
pub use neha_space::identity::{MAX_PASSKEYS, MIN_PASSWORD_BYTES};
pub use neha_space::schema::HOST_SCHEMA_VERSION;

#[cfg(feature = "postgres")]
pub use migrate::{MigrationError, MigrationReport, migrate_database};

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

    /// Hashes a password with Argon2id for fixtures that seed a legacy account row.
    pub fn password_hash(password: &str) -> String {
        super::password::hash_password(password).expect("the test password hash")
    }
}
