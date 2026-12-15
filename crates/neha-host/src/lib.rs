//! The Control Plane and Deployment runtime: Accounts, Host Sessions, passkeys,
//! Authenticators, Space directory, Deployment Providers, credits, live Space
//! lifecycle, and database migration.
//!
//! `neha-host` sits strictly above [`neha_space`]: it implements the narrow
//! Control Plane seams declared in [`neha_space::seam`] and manages Space
//! lifecycle without [`neha_space`] depending on `neha-host`, `neha-host-api`,
//! `webauthn-rs`, or `argon2`.

pub mod auth;
pub(crate) mod channel;
pub(crate) mod control_plane;
#[cfg(feature = "postgres")]
pub mod migrate;
mod oauth;
#[cfg(feature = "postgres")]
pub mod postgres;
pub(crate) mod runtime;
pub(crate) mod store;
pub(crate) mod types;

#[cfg(test)]
mod tests;

pub(crate) use auth::password;
pub use auth::state as auth_state;
pub use auth::{authenticator, passkey};
pub use control_plane::address;
pub use control_plane::credits::{
    AdminBillingConfigPatch, AdminComputerUsageRow, AdminCreditAdjustmentResponse,
    AdminCreditBalanceView, AdminCreditsOverview, AdminDailyUsage, AdminModelUsageRow,
    AdminSpaceCreditDetail, AdminSpaceCreditRow, AdminSpaceUsageRow, AdminUsageSummary,
};
pub use control_plane::providers::{
    AdminAddProviderRequest, AdminCatalogVendor, AdminModelDeclaration, AdminModelView,
    AdminPreviewModelView, AdminPreviewProviderRequest, AdminProviderView, AdminUpdateModelRequest,
};
pub use control_plane::recovery::{
    RecoveredAccount, RecoveryError, recover_authenticator, recover_password,
};
#[cfg(feature = "postgres")]
pub use control_plane::recovery::{recover_authenticator_postgres, recover_password_postgres};
pub use control_plane::routes::{
    AcceptInvitationResponse, AdminAccountView, AdminAccountsResponse, AdminCatalogResponse,
    AdminModelUpdatedResponse, AdminModelsResponse, AdminPreviewModelsResponse,
    AdminProviderCreatedResponse, AdminProvidersResponse, AdminSpaceView, AdminSpacesResponse,
    AuthenticatorSetup, BillingConfigResponse, BrowserConnectPolled, BrowserConnectStart,
    BrowserConnectStarted, ConnectPairResponse, ConnectPairState, CreatedInvitation,
    CreatedSpaceResponse, DeploymentConfig, DeviceApprovalResponse, EmailChangeResponse, HostMe,
    InvitationsResponse, MailTestResponse, SessionView, SpaceInvitationComplete, SpaceView,
    SpacesResponse, UrlResponse,
};
pub use control_plane::security::HostLogin;
pub use neha_host_api::store::{default_compute_pool, valid_compute_pool};
pub use runtime::{
    DeploymentRuntime, DrainPolicy, Hosting, RunningHosting, local_domain,
    validate_cluster_single_origin_origin,
};
pub use store::{
    DATABASE_FILE as HOST_DATABASE_FILE, DEFAULT_SPACE_INVITATION_MAX_USES, DeviceApproval,
    DeviceLoginPreview, DeviceLoginStart, DeviceLoginState, HostAccount, HostDeploymentConfig,
    HostError, HostInvitation, HostModelRecord, HostProviderRecord, HostSession, HostSpace,
    HostSpaceCreditGrant, HostSpaceCreditRecord, HostSpaceInvitation, HostSpaceInvitationSummary,
    HostSpaceMember, HostStore, MAX_SPACE_INVITATION_MAX_USES, SessionRevocation,
    SpaceInvitationStatus, SpaceLeave, invalidate_restored_host_credentials,
};
pub use types::{
    AdmissionSettings, ComputePoolConfig, Config, EmailOtpOutcome, HostingError, MailTransport,
    Mailer, OpenRegistration, Role, SPACE_RETENTION, SmtpScheme, SmtpUrl, SpaceInvitationInfo,
    SpaceInvitationRegistration, reject_legacy_home,
};

/// Offline deployment migration entry points.
pub mod deployment {
    #[cfg(feature = "postgres")]
    pub use crate::migrate;
    pub use neha_space::deployment::invalidate_restored_credentials;
}

/// The Control Plane Host schema version this build writes.
pub const HOST_SCHEMA_VERSION: i64 = 15;

/// The Control Plane Host schema version that introduced compute pools.
///
/// Non-default pool allocation is gated on this fixed baseline, not on
/// [`HOST_SCHEMA_VERSION`], so a later Host schema rollout can keep creating
/// Spaces across pools.
pub const COMPUTE_POOLS_HOST_SCHEMA_VERSION: i64 = 15;

const _: () = assert!(COMPUTE_POOLS_HOST_SCHEMA_VERSION <= HOST_SCHEMA_VERSION);

pub use auth::passkey::MAX_PASSKEYS;
pub use auth::password::MIN_PASSWORD_BYTES;
pub use neha_host_api::RegistrationMode;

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
    pub use super::auth::authenticator::test_support as authenticator;
    pub use super::runtime::test_support as hosting;
    pub use super::runtime::{
        UnfreezeTimeoutHold, hold_unfreeze_timeout_for_test, pause_unfreeze_cleanup_for_test,
        unfreeze_done_for_test,
    };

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
        super::auth::password::hash_password(password).expect("the test password hash")
    }
}
