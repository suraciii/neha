//! The Control Plane: Accounts, Host Sessions, passkeys, Authenticators,
//! Space directory, Deployment Providers, and credits.
//!
//! `neha-host` is the pure Control Plane. It owns the Host schema and the
//! offline Space directory, and it exposes narrow seams for the Deployment
//! runtime in `neha-deployment`; it never links the Space runtime, its record
//! store, or a chat channel client.

pub mod auth;
pub mod client_downloads;
#[doc(hidden)]
pub mod control_plane;
#[doc(hidden)]
pub mod oauth;
#[doc(hidden)]
pub mod store;
#[doc(hidden)]
pub mod types;

#[doc(hidden)]
pub use auth::password;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_keys;
pub use auth::state as auth_state;
pub use auth::{authenticator, passkey};
pub use control_plane::address;
pub use control_plane::credits::{
    AccountBillingOverview, AccountSpaceUsageRow, AccountUsageSummary, AdminAccountCreditDetail,
    AdminAccountCreditRow, AdminAccountUsageRow, AdminBillingConfigPatch, AdminComputerUsageRow,
    AdminCreditAdjustmentResponse, AdminCreditBalanceView, AdminCreditsOverview, AdminDailyUsage,
    AdminModelUsageRow, AdminSpaceUsageRow, AdminUsageSummary,
};
pub use control_plane::providers::{
    AdminAddProviderRequest, AdminCatalogVendor, AdminModelDeclaration, AdminModelView,
    AdminPreviewModelView, AdminPreviewProviderRequest, AdminProviderTestResponse,
    AdminProviderView, AdminUpdateModelRequest, AdminUpdateProviderRequest,
    AdminWebSearchKeyRequest, AdminWebSearchTestResponse, AdminWebSearchUpdate,
};
pub use control_plane::recovery::{
    RecoveredAccount, RecoveryError, SetupTokenKind, SetupTokenState, ensure_setup_token,
    recover_authenticator, recover_password, resolve_setup_token,
};
#[cfg(feature = "postgres")]
pub use control_plane::recovery::{
    recover_authenticator_postgres, recover_password_postgres, resolve_setup_token_postgres,
};
pub use control_plane::routes::{
    AcceptInvitationResponse, AdminAccountView, AdminAccountsResponse, AdminCatalogResponse,
    AdminModelUpdatedResponse, AdminModelsResponse, AdminPreviewModelsResponse,
    AdminProviderCreatedResponse, AdminProviderUpdatedResponse, AdminProvidersResponse,
    AdminSpaceView, AdminSpacesResponse, AuthenticatorSetup, BillingConfigResponse,
    BrowserConnectPolled, BrowserConnectStart, BrowserConnectStarted, ConnectPairResponse,
    ConnectPairState, CreatedInvitation, CreatedSpaceResponse, DeploymentConfig,
    DeviceApprovalResponse, EmailChangeResponse, HostMe, InvitationsResponse, MailTestResponse,
    SessionView, SpaceInvitationComplete, SpaceView, SpacesResponse, UrlResponse,
};
pub use control_plane::security::HostLogin;
pub use neha_host_api::store::{default_compute_pool, valid_compute_pool};
pub use store::{
    DATABASE_FILE as HOST_DATABASE_FILE, DEFAULT_SPACE_INVITATION_MAX_USES, DeviceApproval,
    DeviceLoginPreview, DeviceLoginStart, DeviceLoginState, HostAccount, HostAccountCreditGrant,
    HostAccountCreditRecord, HostDeploymentConfig, HostError, HostInvitation, HostModelRecord,
    HostProviderRecord, HostSession, HostSpace, HostSpaceInvitation, HostSpaceInvitationSummary,
    HostSpaceMember, HostStore, MAX_SPACE_INVITATION_MAX_USES, SessionRevocation,
    SpaceInvitationStatus, SpaceLeave, SpaceStatus, invalidate_restored_host_credentials,
};
pub use types::{
    AdmissionSettings, ComputePoolConfig, Config, EmailOtpOutcome, HostingError, MailTransport,
    Mailer, OpenRegistration, Role, SPACE_RETENTION, SmtpScheme, SmtpUrl, SpaceInvitationInfo,
    SpaceInvitationRegistration, reject_legacy_home,
};

/// The Control Plane Host schema version this build writes.
pub const HOST_SCHEMA_VERSION: i64 = 24;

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
pub use neha_host_api::{
    AdminMcpOAuthClientInput, AdminMcpOAuthClientView, AdminPluginBuiltinView, AdminPluginIndex,
    AdminPluginSettings, AdminPluginSettingsView,
};

/// Reads `NEHA_REGISTRATION_MODE`; an unset value defaults to `invite_only`.
pub fn registration_mode_from_env() -> Result<RegistrationMode, neha::config::ConfigError> {
    let Some(value) = std::env::var_os("NEHA_REGISTRATION_MODE") else {
        return Ok(RegistrationMode::default());
    };
    let value = value.to_str().ok_or_else(|| {
        neha::config::ConfigError::Invalid("NEHA_REGISTRATION_MODE is not UTF-8".to_owned())
    })?;
    RegistrationMode::parse(value)
        .map_err(|message| neha::config::ConfigError::Invalid(message.to_owned()))
}

/// Reads the optional `NEHA_BILLING_SUPPORT_URL` Operator contact link.
///
/// Only an `https://` URL without userinfo or a `mailto:` address is accepted;
/// any control character, other scheme, or malformed value refuses startup.
/// An unset variable keeps every client's existing wording.
pub fn billing_support_url_from_env() -> Result<Option<String>, neha::config::ConfigError> {
    let Some(value) = std::env::var_os("NEHA_BILLING_SUPPORT_URL") else {
        return Ok(None);
    };
    let value = value.into_string().map_err(|_| {
        neha::config::ConfigError::Invalid("NEHA_BILLING_SUPPORT_URL is not UTF-8".to_owned())
    })?;
    validate_billing_support_url(&value)
        .map(Some)
        .map_err(neha::config::ConfigError::Invalid)
}

/// Validates and trims one `NEHA_BILLING_SUPPORT_URL` value.
fn validate_billing_support_url(raw: &str) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err("NEHA_BILLING_SUPPORT_URL must not be empty".to_owned());
    }
    if value.chars().any(char::is_control) {
        return Err("NEHA_BILLING_SUPPORT_URL must not contain control characters".to_owned());
    }
    let parsed = reqwest::Url::parse(value)
        .map_err(|_| "NEHA_BILLING_SUPPORT_URL must be an https:// or mailto: URL".to_owned())?;
    match parsed.scheme() {
        "https" => {
            if parsed.host_str().is_none() {
                return Err("NEHA_BILLING_SUPPORT_URL must name an https host".to_owned());
            }
            let authority = value
                .strip_prefix("https://")
                .and_then(|rest| rest.split(['/', '?', '#']).next())
                .unwrap_or("");
            if authority.contains('@')
                || !parsed.username().is_empty()
                || parsed.password().is_some()
            {
                return Err("NEHA_BILLING_SUPPORT_URL must not contain userinfo".to_owned());
            }
            Ok(value.to_owned())
        }
        "mailto" => {
            let recipient = parsed.path();
            if recipient.is_empty() || !recipient.contains('@') {
                return Err("NEHA_BILLING_SUPPORT_URL must name a mailto recipient".to_owned());
            }
            Ok(value.to_owned())
        }
        _ => Err("NEHA_BILLING_SUPPORT_URL must be an https:// or mailto: URL".to_owned()),
    }
}

#[cfg(test)]
mod billing_support_url_tests {
    use super::validate_billing_support_url;

    #[test]
    fn accepts_https_without_userinfo_and_mailto_recipients() {
        assert_eq!(
            validate_billing_support_url(" https://example.com/credits/ "),
            Ok("https://example.com/credits/".to_owned())
        );
        assert_eq!(
            validate_billing_support_url("https://example.com/credits?from=chat#amount"),
            Ok("https://example.com/credits?from=chat#amount".to_owned())
        );
        assert_eq!(
            validate_billing_support_url("mailto:support@example.com?subject=Credit"),
            Ok("mailto:support@example.com?subject=Credit".to_owned())
        );
    }

    #[test]
    fn rejects_non_https_schemes_userinfo_and_control_characters() {
        for raw in [
            "",
            "http://example.com/credits",
            "javascript:alert(1)",
            "data:text/html,no",
            "ftp://example.com/credits",
            "https://user:pass@example.com/credits",
            "https://user@example.com/credits",
            "https://@example.com/credits",
            "https://example.com/\ncredits",
            "https://example.com/\tcredits",
            "mailto:",
            "mailto:not-an-address",
        ] {
            assert!(
                validate_billing_support_url(raw).is_err(),
                "{raw:?} must be refused"
            );
        }
    }
}

/// What integration tests need from inside `neha-host`.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    pub use super::auth::authenticator::test_support as authenticator;
    pub use super::store::security_tests;

    pub mod plugins;

    /// Hashes a password with fast test Argon2id parameters for fixtures that
    /// seed a legacy account row.
    pub fn password_hash(password: &str) -> String {
        super::auth::password::PasswordHashParams::FAST_FOR_TEST
            .hash_password(password)
            .expect("the test password hash")
    }

    /// Signs one OIDC identity token with an RSA private key for a fixture
    /// Identity Provider; the Control Plane owns the JWT crate.
    pub fn sign_oidc_token(private_der: &[u8], kid: &str, claims: &serde_json::Value) -> String {
        use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(kid.to_owned());
        encode(&header, claims, &EncodingKey::from_rsa_der(private_der))
            .expect("a signed identity token")
    }
}
