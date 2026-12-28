//! The deployment's own database seam: Accounts, Sessions, and Spaces.
//!
//! This database is the hosting layer's authority. A Space never reads it; it
//! learns only the narrow facts a delegated session needs.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::RwLock;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use neha::id::Id;
#[cfg(feature = "postgres")]
use neha_sql::db::{DbExec, LockKey};
use neha_sql::db::{DbRead, DbTx};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool};
use sqlx::{Connection as _, Row as _, SqliteConnection};
use thiserror::Error;

mod accounts;
mod billing;
mod identities;
#[cfg(test)]
mod persisted_tests;
mod plugin_settings;
pub mod push_relay;
mod rows;
pub mod schema;
mod security;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod security_tests;
mod sessions;
mod spaces;

use sessions::liveness_cutoffs;

pub use neha::identity::{
    normalize_code as normalize_device_code, random_code as random_device_code,
};

/// Makes a random URL-safe secret.
pub fn random_token() -> String {
    use rand::RngExt as _;
    let mut bytes = [0_u8; 32];
    rand::rng().fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Returns a secret's SHA-256 digest.
pub fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Binds one email code to the exact Space invitation it verifies.
pub fn space_invitation_code_purpose(invitation: Id) -> String {
    format!("space-invite:{invitation}")
}

/// Returns whether a string has the exact shape of an invitation token.
pub(crate) fn canonical_invitation_token(token: &str) -> bool {
    token.len() == 43
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Makes a 16-byte URL-safe device identifier.
pub(crate) fn random_device_id() -> String {
    neha::identity::random_base64(16)
}

/// Returns the digest that binds a device code without retaining it.
pub(crate) fn device_code_hash(code: &str) -> [u8; 32] {
    hash_token(&normalize_device_code(code))
}

/// Derives the bearer token for one invitation from its immutable id and the
/// Deployment key. Retrying the same live label and creator can therefore
/// return the same link without storing plaintext or making tokens guessable.
pub fn space_invitation_token(key: &[u8; 32], invitation: Id) -> Result<String, HostError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| HostError::Invalid("the invitation key is unavailable".to_owned()))?;
    mac.update(b"neha-space-invitation-v1\0");
    mac.update(invitation.as_uuid().as_bytes());
    Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

/// Derives the pairwise subject one Account presents inside one Space.
///
/// Kept as the single authoritative implementation shared by `Hosting` and
/// `HostStore` so every Membership write and lookup agrees on the exact key.
pub fn pairwise_subject(key: &[u8; 32], space: Id, account: Id) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("an HMAC key");
    mac.update(space.to_string().as_bytes());
    mac.update(b"\0");
    mac.update(account.to_string().as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// Binds one Email code to the Account whose address it may change.
///
/// Kept here, rather than beside each backend's invitation purpose, so the
/// Control Plane that issues the code and both stores that spend it share one
/// authoritative spelling.
pub fn email_change_code_purpose(account: Id) -> String {
    format!("email-change:{account}")
}

/// Binds one password-reset code to the Account that requested it.
pub fn reset_code_purpose(account: Id) -> String {
    format!("reset:{account}")
}

/// Binds one existing-Account sign-in code to the Account it was issued for.
pub(crate) fn email_otp_code_purpose(account: Id) -> String {
    format!("email_otp:{account}")
}

/// The file the deployment database lives in.
pub const DATABASE_FILE: &str = "host.db";

/// The schema version this build writes.
pub use crate::HOST_SCHEMA_VERSION as SCHEMA_VERSION;

/// The Host tables whose rows can authenticate a Client or Worker.
///
/// A restore keeps Accounts and the credentials that belong to them (password,
/// passkeys, Authenticators), but a Session, one-use code, handoff, invitation,
/// operator token, or in-flight device login issued before the backup must not
/// survive it.
const RESTORED_CREDENTIAL_TABLES: [&str; 10] = [
    "host_sessions",
    "space_sessions",
    "handoffs",
    "operator_tokens",
    "email_codes",
    "account_invitations",
    "space_invitations",
    "host_device_logins",
    "push_relay_channels",
    "push_relay_messages",
];

/// Refuses a restored Host database written by a newer build.
pub async fn reject_restored_host_schema(root: &Path) -> Result<(), HostError> {
    let mut connection = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(root.join("host").join(DATABASE_FILE))
            .read_only(true),
    )
    .await?;
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut connection)
        .await?;
    connection.close().await?;
    if version > SCHEMA_VERSION {
        return Err(HostError::Invalid(
            "the restored Host database is newer than this build".to_owned(),
        ));
    }
    Ok(())
}

/// Clears every Host credential a backup may carry across a restore.
///
/// The caller owns the restored tree and keeps the deployment stopped. A table
/// a backup from an older schema does not have is skipped, so the same restore
/// command keeps working across schema versions.
pub async fn invalidate_restored_host_credentials(root: &Path) -> Result<(), HostError> {
    reject_restored_host_schema(root).await?;
    let options = SqliteConnectOptions::new()
        .filename(root.join("host").join(DATABASE_FILE))
        .create_if_missing(false)
        .busy_timeout(Duration::from_secs(5));
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let rows = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table'")
        .fetch_all(&mut connection)
        .await?;
    let existing: BTreeSet<String> = rows
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect();
    let mut transaction = connection.begin().await?;
    for table in RESTORED_CREDENTIAL_TABLES {
        if existing.contains(table) {
            sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
                .execute(&mut *transaction)
                .await?;
        }
    }
    transaction.commit().await?;
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut connection)
        .await?;
    connection.close().await?;
    Ok(())
}

/// A Host Session expires after thirty days without activity.
pub(crate) const SESSION_IDLE_TTL_SECS: i64 = 30 * 24 * 60 * 60;
/// A Host Session expires after one hundred eighty days regardless of activity.
pub(crate) const SESSION_AGE_TTL_SECS: i64 = 180 * 24 * 60 * 60;

/// How long a logically deleted Space remains restorable on disk.
pub const DELETED_SPACE_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The default number of Accounts one Space invitation admits.
pub use neha::seam::DEFAULT_SPACE_INVITATION_MAX_USES;

/// The largest finite use cap a Space invitation accepts (`0` means unlimited).
pub const MAX_SPACE_INVITATION_MAX_USES: u32 = 10_000;

/// The most pending direct invitations one Space may hold at a time.
pub const MAX_PENDING_DIRECT_INVITATIONS: u32 = 100;

/// Validates a Space invitation use limit (`0` = unlimited, `1..=10_000` = finite).
pub fn validate_space_invitation_max_uses(max_uses: u32) -> Result<u32, HostError> {
    if max_uses > MAX_SPACE_INVITATION_MAX_USES {
        return Err(HostError::Invalid(format!(
            "max_uses must be 0 (unlimited) or at most {MAX_SPACE_INVITATION_MAX_USES}"
        )));
    }
    Ok(max_uses)
}

/// The Space, inviter, expiry, and email-verification requirement of one token.
pub type SpaceInvitationLookup = (Id, Id, i64, bool);

/// What can go wrong in the deployment database.
#[derive(Debug, Error)]
pub enum HostError {
    /// The database failed.
    #[error("host database error: {0}")]
    Database(#[from] sqlx::Error),
    /// A file could not be read or written.
    #[error("host file error: {0}")]
    Io(#[from] std::io::Error),
    /// The email is already used.
    #[error("that email is already registered")]
    EmailTaken,
    /// The username is already used.
    #[error("that username is already registered")]
    UsernameTaken,
    /// The email belongs to an Account that must sign in first.
    #[error("that email is already registered")]
    AccountExists,
    /// The Space address is already used.
    #[error("that Space address is taken")]
    AddressTaken,
    /// The custom Space domain is already assigned to another Space.
    #[error("that custom domain is already assigned to another Space")]
    CustomHostTaken,
    /// The requested Space does not exist.
    #[error("no such Space")]
    SpaceNotFound,
    /// The Space Owner cannot leave without an ownership transfer.
    #[error("the Space Owner cannot leave")]
    SpaceOwnerCannotLeave,
    /// The confirmation did not name the Space exactly.
    #[error("the Space name does not match")]
    ConfirmationMismatch,
    /// The Account is frozen.
    #[error("this Account is not active")]
    AccountDisabled,
    /// The Account has no Space left to create.
    #[error("this Account has no Space left to create")]
    Quota,
    /// The deployment has no Space capacity left.
    #[error("this deployment has no Space capacity left")]
    Capacity,
    /// The deployment already has its first Account.
    #[error("this deployment already has an account")]
    AlreadyInitialized,
    /// The setup token is not valid, used, or expired.
    #[error("the setup token is not valid or has expired")]
    Token,
    /// An Account invitation is not valid for this request.
    #[error("{0}")]
    Invitation(&'static str),
    /// A Space invitation has already been used, revoked, declined, or expired.
    #[error("the invitation is no longer pending")]
    InvitationNotPending,
    /// A live direct invitation already addresses this recipient in this Space.
    #[error("an invitation for that recipient is already pending")]
    InvitationAlreadyPending,
    /// The direct invitation's recipient already belongs to the Space.
    #[error("that Account is already a Member of this Space")]
    RecipientAlreadyMember,
    /// The Space already holds the most pending direct invitations it may.
    #[error("this Space already has the maximum number of pending direct invitations")]
    InvitationLimitReached,
    /// A previous Membership still awaits Space-side cleanup.
    #[error("the previous Membership is still being cleaned up; try again")]
    MembershipCleanupPending,
    /// A value did not fit.
    #[error("{0}")]
    Invalid(String),
    /// An email address is not usable as a sign-in identifier.
    #[error("enter an email address, such as you@example.com")]
    InvalidEmail,
    /// A username is not usable as a sign-in identifier.
    #[error("{0}")]
    InvalidUsername(&'static str),
    /// A display name is empty or too long.
    #[error("a display name is 1 to 64 characters")]
    InvalidDisplayName,
    /// The Session that authorized a credential change ended.
    #[error("this session was removed")]
    SessionEnded,
    /// The credential is already registered.
    #[error("that passkey is already registered")]
    PasskeyTaken,
    /// The Account already holds ten passkeys.
    #[error("this Account holds as many passkeys as it may")]
    PasskeyLimit,
    /// The credential is absent or belongs to another Account.
    #[error("no such passkey")]
    PasskeyMissing,
    /// The credential's signature counter did not advance.
    #[error("that passkey was already used")]
    PasskeyReplayed,
    /// A password alone cannot sign in an Account with an Authenticator.
    #[error("an Authenticator code is required")]
    AuthenticatorRequired,
    /// The password or Authenticator changed during sign-in.
    #[error("the sign-in changed; start again")]
    SignInChanged,
    /// An Authenticator code is wrong or was already used.
    #[error("the Authenticator code is not valid")]
    InvalidCode,
    /// The device code is unknown, expired, or already claimed.
    #[error("no such device login")]
    DeviceNotFound,
    /// Too many device logins are waiting.
    #[error("too many device logins are waiting")]
    DeviceCapacity,
    /// The CLI token is already a Session.
    #[error("that token is already in use")]
    TokenTaken,
    /// A credit revocation exceeded the Space's remaining balance.
    #[error("cannot revoke more than the Space's remaining credit")]
    InsufficientCredit,
    /// The external identity already signs in another Account.
    #[error("that external account is already linked to another Account")]
    IdentityTaken,
    /// The Account owns no such external identity.
    #[error("no such linked account")]
    IdentityMissing,
    /// Removing this identity would leave the Account no way to sign in.
    #[error("that is the only way this Account can sign in")]
    LastSignInMethod,
    /// Another Deployment OAuth client already names this URL.
    #[error("another Deployment OAuth client already names this URL")]
    OAuthClientUrlTaken,
    /// The Deployment Provider does not exist.
    #[error("no such Deployment Provider")]
    DeploymentProviderNotFound,
    /// The Deployment Provider already lists a Model with this name.
    #[error("Model {0:?} already exists on this Deployment Provider")]
    DeploymentModelTaken(String),
}

pub use neha_host_api::store::{
    DEFAULT_COMPUTE_POOL, HostAccount, HostAccountCreditGrant, HostDeploymentConfig, HostIdentity,
    HostInvitation, HostSpace, HostSpaceInvitation, HostSpaceInvitationSummary,
    SpaceInvitationKind, SpaceInvitationStatus, SpaceStatus, valid_compute_pool,
};
pub(crate) use plugin_settings::{HostMcpOAuthClientRecord, HostPluginIndex, HostPluginSettings};

pub trait HostDeploymentConfigExt: Sized {
    /// Applies the startup environment default for the Hosted Compute rate when
    /// the Operator has never explicitly configured one.
    #[must_use]
    fn with_environment_rate_default(self) -> Self;

    /// Applies only the unscaled USD Hosted Compute startup environment default
    /// for single-Space Hosted Deployments (which bill in USD/hr and carry no
    /// Credits).
    #[must_use]
    fn with_single_space_usd_rate_default(self) -> Self;

    /// Applies one raw default rate only while no rate is explicitly configured.
    ///
    /// Crate-visible so the migration tests can prove a legacy explicit rate
    /// stays authoritative without mutating the process environment.
    #[must_use]
    fn with_rate_default(self, raw: Option<&str>) -> Self;

    /// Applies Credits-first and USD-fallback raw environment defaults only
    /// while no rate is explicitly configured.
    #[must_use]
    fn with_rate_defaults(self, credits_raw: Option<&str>, usd_raw: Option<&str>) -> Self;

    /// Applies the optional `NEHA_CATALOG_CREDITS_PER_USD` raw environment
    /// default only while no Catalog Credit scale is explicitly configured.
    #[must_use]
    fn with_catalog_scale_default(self, raw: Option<&str>) -> Self;
}

impl HostDeploymentConfigExt for HostDeploymentConfig {
    fn with_environment_rate_default(self) -> Self {
        let catalog_scale_raw = std::env::var("NEHA_CATALOG_CREDITS_PER_USD")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let credits_raw = std::env::var("NEHA_HOSTED_COMPUTE_RATE_CREDITS_PER_HOUR")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let usd_raw = std::env::var("NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        self.with_catalog_scale_default(catalog_scale_raw.as_deref())
            .with_rate_defaults(credits_raw.as_deref(), usd_raw.as_deref())
    }

    fn with_single_space_usd_rate_default(mut self) -> Self {
        self.catalog_credits_per_usd = neha::usage::DEFAULT_CATALOG_CREDITS_PER_USD;
        self.catalog_credits_per_usd_configured = false;
        let usd_raw = std::env::var("NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        self.with_rate_default(usd_raw.as_deref())
    }

    fn with_catalog_scale_default(mut self, raw: Option<&str>) -> Self {
        if self.catalog_credits_per_usd_configured {
            return self;
        }
        let Some(raw) = raw else {
            self.catalog_credits_per_usd = neha::usage::DEFAULT_CATALOG_CREDITS_PER_USD;
            return self;
        };
        match neha::usage::parse_catalog_credits_per_usd(raw) {
            Ok(scale) => self.catalog_credits_per_usd = scale,
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.catalog_credit_scale_invalid",
                    scale = %raw,
                    error = %error,
                    "ignoring an invalid NEHA_CATALOG_CREDITS_PER_USD; keeping default catalog credit scale"
                );
                self.catalog_credits_per_usd = neha::usage::DEFAULT_CATALOG_CREDITS_PER_USD;
            }
        }
        self
    }

    fn with_rate_defaults(mut self, credits_raw: Option<&str>, usd_raw: Option<&str>) -> Self {
        if self.hosted_compute_rate_configured {
            return self;
        }
        if let Some(raw) = credits_raw {
            match neha::usage::parse_credits_to_milli(raw) {
                Ok(rate) => {
                    self.hosted_compute_rate_micro_usd_per_hour = rate;
                    return self;
                }
                Err(error) => tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.compute_rate_invalid",
                    rate = %raw,
                    error = %error,
                    "ignoring an invalid NEHA_HOSTED_COMPUTE_RATE_CREDITS_PER_HOUR"
                ),
            }
        }
        self.with_rate_default(usd_raw)
    }

    fn with_rate_default(mut self, raw: Option<&str>) -> Self {
        if self.hosted_compute_rate_configured {
            return self;
        }
        let Some(raw) = raw else {
            // Without a deployment default the stored rate is never
            // authoritative: it can only be a stale value frozen by an older
            // write path, so it must not keep pricing Hosted Compute.
            self.hosted_compute_rate_micro_usd_per_hour = 0;
            return self;
        };
        match neha::usage::parse_usd_to_micro_usd(raw) {
            Ok(rate) => {
                self.hosted_compute_rate_micro_usd_per_hour =
                    neha::usage::scale_micro_usd_to_milli_credits(
                        rate,
                        self.catalog_credits_per_usd,
                    );
            }
            Err(error) => tracing::warn!(
                target: "neha::hosting",
                event = "hosting.compute_rate_invalid",
                rate = %raw,
                error = %error,
                "ignoring an invalid NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR; keeping the configured Hosted Compute rate"
            ),
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{HostDeploymentConfig, HostDeploymentConfigExt as _};

    #[test]
    fn an_unconfigured_rate_takes_the_default_until_explicitly_set() {
        let free = HostDeploymentConfig::default();
        assert_eq!(
            free.clone()
                .with_rate_default(Some("0.065"))
                .hosted_compute_rate_micro_usd_per_hour,
            65_000,
            "an unconfigured rate follows the deployment default"
        );
        assert_eq!(
            free.clone()
                .with_rate_default(Some("not a price"))
                .hosted_compute_rate_micro_usd_per_hour,
            0,
            "a malformed default keeps Hosted Compute Free"
        );
        assert_eq!(
            free.clone()
                .with_rate_defaults(Some("60"), Some("0.10"))
                .hosted_compute_rate_micro_usd_per_hour,
            60_000,
            "NEHA_HOSTED_COMPUTE_RATE_CREDITS_PER_HOUR takes precedence over USD fallback"
        );
        assert_eq!(
            free.clone()
                .with_rate_defaults(Some("bad"), Some("0.075"))
                .hosted_compute_rate_micro_usd_per_hour,
            75_000,
            "an invalid Credits default falls back to the USD default"
        );
        assert_eq!(
            free.clone()
                .with_rate_defaults(Some("bad"), None)
                .hosted_compute_rate_micro_usd_per_hour,
            0,
            "an invalid Credits default with no USD fallback leaves Hosted Compute Free"
        );
        let stale_unconfigured = HostDeploymentConfig {
            hosted_compute_rate_micro_usd_per_hour: 65_000,
            ..HostDeploymentConfig::default()
        };
        assert_eq!(
            stale_unconfigured
                .with_rate_default(None)
                .hosted_compute_rate_micro_usd_per_hour,
            0,
            "a stale unconfigured rate is cleared when no default supplies one"
        );
        let explicitly_free = HostDeploymentConfig {
            hosted_compute_rate_configured: true,
            ..HostDeploymentConfig::default()
        };
        assert_eq!(
            explicitly_free
                .with_rate_default(Some("0.065"))
                .hosted_compute_rate_micro_usd_per_hour,
            0,
            "an explicit $0 rate stays Free"
        );
        let explicitly_priced = HostDeploymentConfig {
            hosted_compute_rate_micro_usd_per_hour: 60_000,
            hosted_compute_rate_configured: true,
            ..HostDeploymentConfig::default()
        };
        assert_eq!(
            explicitly_priced
                .clone()
                .with_catalog_scale_default(Some("720"))
                .catalog_credits_per_usd,
            720,
            "NEHA_CATALOG_CREDITS_PER_USD supplies the default when unconfigured"
        );
        assert_eq!(
            free.clone()
                .with_catalog_scale_default(Some("720"))
                .with_rate_default(Some("0.05"))
                .hosted_compute_rate_micro_usd_per_hour,
            36_000,
            "legacy USD compute fallback scales by catalog_credits_per_usd (0.05 * 720 = 36 credits/hr)"
        );
        assert_eq!(
            free.clone()
                .with_catalog_scale_default(Some("720"))
                .with_rate_defaults(Some("50"), Some("0.05"))
                .hosted_compute_rate_micro_usd_per_hour,
            50_000,
            "explicit Credits compute env default is never re-scaled"
        );
        let configured_scale = HostDeploymentConfig {
            catalog_credits_per_usd: 800,
            catalog_credits_per_usd_configured: true,
            ..HostDeploymentConfig::default()
        };
        assert_eq!(
            configured_scale
                .with_catalog_scale_default(Some("720"))
                .catalog_credits_per_usd,
            800,
            "an Operator-configured catalog scale outranks the env default"
        );
        assert_eq!(
            explicitly_priced
                .with_rate_default(Some("0.065"))
                .hosted_compute_rate_micro_usd_per_hour,
            60_000,
            "an explicit rate wins over the default"
        );
    }
}

/// One Operator-configured Deployment hosted Provider (key stays sealed in Control Plane DB).
#[derive(Clone, Debug)]
pub struct HostProviderRecord {
    pub id: Id,
    pub name: String,
    pub protocol: String,
    pub base_url: String,
    pub vendor: Option<String>,
    pub sealed_api_key: Vec<u8>,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// How an atomic Host Model update changes `host_deployment_config.default_model_id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostDefaultModelUpdate {
    /// Leave `default_model_id` untouched.
    Keep,
    /// Set `default_model_id` to the named Model.
    Set(Id),
    /// Clear `default_model_id` only if it currently names this Model.
    ClearIf(Id),
}

/// One Model belonging to a Deployment hosted Provider.
#[derive(Clone, Debug)]
pub struct HostModelRecord {
    pub id: Id,
    pub provider_id: Id,
    pub name: String,
    pub display_name: Option<String>,
    pub context_limit: u32,
    pub max_output: u32,
    pub reads_images: bool,
    pub tools: bool,
    pub thinking: Option<neha::surface::Thinking>,
    pub pricing: Option<neha::usage::ModelPricing>,
    pub published: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One Account's Deployment hosted credit pool balance.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct HostAccountCreditRecord {
    pub account_id: Id,
    pub granted_micro_usd: u64,
    pub spent_micro_usd: u64,
    /// Consumed Deployment spend attributable to Hosted Compute in micro-USD.
    pub compute_spent_micro_usd: u64,
    pub suspended: bool,
    pub updated_at: i64,
}

/// One idempotent Deployment Model usage debit recorded in `host_deployment_usage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostDeploymentUsageRow {
    pub id: Id,
    pub idempotency_key: String,
    pub space_id: Id,
    pub account_id: Option<Id>,
    pub provider_id: Id,
    pub model_id: Option<Id>,
    pub model_name: String,
    pub usage: neha::usage::Usage,
    pub cost_micro_usd: u64,
    pub cache_savings_micro_usd: u64,
    pub created_at: i64,
    pub month_key: String,
    pub day_key: String,
}

/// One idempotent Hosted Compute slice debit recorded in
/// `host_deployment_compute_usage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostComputeUsageRow {
    pub id: Id,
    pub idempotency_key: String,
    pub space_id: Id,
    pub account_id: Option<Id>,
    pub computer_id: Id,
    pub session_id: String,
    pub slice_index: u64,
    pub duration_seconds: u64,
    pub rate_micro_usd_per_hour: u64,
    pub cost_micro_usd: u64,
    pub created_at: i64,
    pub month_key: String,
    pub day_key: String,
}

/// Aggregated Deployment Model usage across a filtered period.
///
/// Every token total follows [`neha::usage::Usage::budgeted`] where the report
/// counts budgeted tokens, so `reasoning` never enters `daily.tokens`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostModelUsageAggregate {
    pub calls: u64,
    pub usage: neha::usage::Usage,
    pub cost_micro_usd: u64,
    pub cache_savings_micro_usd: u64,
    pub daily: Vec<HostModelDayUsage>,
    pub accounts: Vec<HostAccountModelUsage>,
    pub spaces: Vec<HostSpaceModelUsage>,
    pub models: Vec<HostModelUsageGroup>,
}

/// One Account's aggregated Deployment Model usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostAccountModelUsage {
    pub account_id: Id,
    pub calls: u64,
    pub usage: neha::usage::Usage,
    pub cost_micro_usd: u64,
}

/// One day's aggregated Deployment Model usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostModelDayUsage {
    pub day: String,
    pub calls: u64,
    /// Sum of `uncached_input + cache_read + cache_write + output` (no reasoning).
    pub tokens: u64,
    pub cost_micro_usd: u64,
}

/// One Space's aggregated Deployment Model usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostSpaceModelUsage {
    pub space_id: Id,
    pub calls: u64,
    pub usage: neha::usage::Usage,
    pub cost_micro_usd: u64,
}

/// One `(provider_id, model_name)` Deployment Model usage total.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostModelUsageGroup {
    pub provider_id: Id,
    pub model_name: String,
    pub calls: u64,
    pub usage: neha::usage::Usage,
    pub cost_micro_usd: u64,
    pub cache_savings_micro_usd: u64,
}

/// Aggregated Hosted Compute usage across a filtered period.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostComputeUsageAggregate {
    pub cost_micro_usd: u64,
    pub seconds: u64,
    /// Sum over every Space's `COUNT(DISTINCT session_id)`.
    pub sessions: u64,
    pub daily: Vec<HostComputeDayUsage>,
    pub accounts: Vec<HostComputeAccountUsage>,
    pub spaces: Vec<HostComputeSpaceUsage>,
    pub computers: Vec<HostComputerUsageGroup>,
}

/// One Account's aggregated Hosted Compute usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostComputeAccountUsage {
    pub account_id: Id,
    pub cost_micro_usd: u64,
    pub seconds: u64,
    pub sessions: u64,
}

/// One day's aggregated Hosted Compute usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostComputeDayUsage {
    pub day: String,
    pub cost_micro_usd: u64,
    pub seconds: u64,
}

/// One Space's aggregated Hosted Compute usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostComputeSpaceUsage {
    pub space_id: Id,
    pub cost_micro_usd: u64,
    pub seconds: u64,
    pub sessions: u64,
}

/// One Computer's aggregated Hosted Compute usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostComputerUsageGroup {
    pub space_id: Id,
    pub computer_id: Id,
    pub sessions: u64,
    pub seconds: u64,
    pub cost_micro_usd: u64,
}

/// One stored passkey credential and its Account-facing metadata.
#[derive(Clone, Debug)]
pub struct HostPasskey {
    /// The credential identifier bytes.
    pub credential_id: Vec<u8>,
    /// The Account that owns it.
    pub account_id: Id,
    /// The serialized WebAuthn public credential.
    pub passkey_json: String,
    /// The optional human-readable name.
    pub name: Option<String>,
    /// When the Account added it, in Unix microseconds.
    pub created_at: i64,
}

/// The atomic state transition a verified passkey assertion performs.
pub(crate) type HostPasskeyUpdate<'a> =
    Box<dyn FnOnce(&str) -> Result<Option<String>, HostError> + Send + 'a>;

/// One sealed Authenticator seed and its replay-protection state.
#[derive(Clone, Debug)]
pub struct HostAuthenticator {
    /// The Account that owns the seed.
    pub account_id: Id,
    /// `nonce || ciphertext || tag`, bound to the Account as AAD.
    pub sealed_seed: Vec<u8>,
    /// Whether a valid code enabled the seed.
    pub confirmed: bool,
    /// The last accepted RFC 6238 step.
    pub last_step: Option<i64>,
    /// When the row last changed, in Unix microseconds.
    pub updated_at: i64,
}

/// The one-time answer that starts a CLI device login.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceLoginStart {
    /// The identifier the CLI polls with.
    pub device: String,
    /// The code a signed-in User enters.
    pub code: String,
}

/// The state a CLI observes for its device login.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceLoginState {
    /// No User has decided yet.
    Pending,
    /// A User approved it; the CLI's own token is now a Host Session.
    Approved {
        /// The Account bound to the terminal.
        account: HostAccount,
    },
    /// A User declined it.
    Denied,
}

/// The public facts about a pending terminal sign-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceLoginPreview {
    /// The terminal's self-reported name.
    pub client: String,
    /// The remaining lifetime in whole seconds.
    pub expires_in: u64,
    /// The kind of client that started the request, when it named one.
    pub client_kind: Option<String>,
    /// Whether the request carried a Space invitation.
    ///
    /// The invitation may have expired or been spent, so this stays true while
    /// `space` stays absent; carrying an invitation is not the same as being
    /// able to show its details.
    pub invitation: bool,
    /// The Space details the invitation still opens, when it is still usable.
    pub space: Option<DevicePreviewSpace>,
}

/// The public facts a pending device request reveals about the Space it joins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicePreviewSpace {
    /// The Space's readable name.
    pub space_name: String,
    /// The inviting Owner's display name.
    pub inviter: String,
    /// The role the invitation grants.
    pub role: String,
}

/// The Account bound by one device-code approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceApproval {
    /// The Account whose ordinary Host Session was created.
    pub account: HostAccount,
    /// Whether this answer replays an earlier approval by the same Account.
    pub already_bound: bool,
}

/// One signed-in client of the deployment.
#[derive(Clone, Debug)]
pub struct HostSession {
    /// The session identifier.
    pub id: Id,
    /// The account it signs in.
    pub account_id: Id,
    /// When it signed in.
    pub created_at: i64,
    /// When it last acted.
    pub last_seen: i64,
    /// The kind of client that signed in.
    pub kind: String,
    /// The name the client gave itself.
    pub name: String,
    /// The passkey that created the session, when one did.
    pub passkey_id: Option<Vec<u8>>,
}

/// One active Member of a Space, as the Control Plane stores the Membership.
///
/// A response that lists Members projects this row into its own DTO; the
/// storage row itself is never a wire shape.
#[derive(Clone, Debug)]
pub struct HostSpaceMember {
    /// The Member's host Account.
    pub account_id: Id,
    /// The email the Member signs in with, when the deployment requires one.
    pub email: Option<String>,
    /// The Local username the Member signs in with.
    pub username: Option<String>,
    /// The name the Member shows in this deployment.
    pub display_name: String,
    /// The Member's role in this Space.
    pub role: String,
    /// When this Membership began.
    pub joined_at: i64,
    /// Whether this Member's host Account is a deployment Operator.
    pub is_operator: bool,
    /// Whether this Member's host Account has a confirmed Authenticator.
    pub has_authenticator: bool,
    /// Pairwise delegated subject stored on `space_members`, when populated.
    pub subject: Option<String>,
}

/// A credential one Space issued for a host session.
#[derive(Clone, Debug)]
pub struct SpaceSession {
    /// The Space it belongs to.
    pub space_id: Id,
    /// The account it signs in.
    pub account_id: Id,
    /// The host session that admitted it.
    pub host_session_id: Id,
}

/// One live Space credential resolved with its Host Session and Account.
///
/// This is the single JOIN resolution [`HostStore::resolve_space_session_full`]
/// returns: every liveness condition (Space active and undeleted, Membership
/// present, Host Session live, Account active) is part of the same query, so
/// callers never assemble a partial answer from separate reads.
#[derive(Clone, Debug)]
pub struct ResolvedSpaceSession {
    /// The live Host Account the credential signs in.
    pub account: HostAccount,
    /// The live Host Session that admitted the Space credential.
    pub session: HostSession,
}

/// The Sessions and derived Space credentials one revocation transaction closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRevocation {
    /// The Account that owned the revoked Sessions.
    pub account_id: Id,
    /// The root Session identifiers removed by the transaction.
    pub sessions: Vec<Id>,
    /// The exact `(space_id, host_session_id)` credentials removed.
    pub credentials: Vec<(Id, Id)>,
}

/// One committed address change: what the row was and what it became.
#[derive(Clone, Debug)]
pub struct EmailChange {
    /// The Account after the change.
    pub account: HostAccount,
    /// The address the Account used before the change.
    pub previous_email: String,
    /// Whether the previous address was verified when it moved.
    pub previous_verified: bool,
}

/// The credential changes one offline recovery command committed.
///
/// The Deployment is stopped while the command runs, so the transaction
/// clears every Session and handoff that could still admit the old
/// credential instead of notifying Spaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfflineRecovery {
    /// The Account whose credential changed.
    pub account_id: Id,
    /// Whether an Authenticator row was removed.
    pub removed_authenticator: bool,
    /// The Host Sessions and derived Space credentials the transaction closed.
    pub revoked: SessionRevocation,
    /// How many pending handoffs the transaction cleared.
    pub revoked_handoffs: usize,
}

/// The authoritative result of one Member leaving a Space.
#[derive(Clone, Debug)]
pub struct SpaceLeave {
    /// The Space the Member left.
    pub space: HostSpace,
    /// The root Sessions whose Space credentials were removed.
    pub host_sessions: Vec<Id>,
    /// The Membership generation this leave closes. It changes on every
    /// re-invitation and keys the Space-side idempotent cleanup commands.
    pub generation: i64,
    /// Whether the Space-side cleanup had already completed.
    pub cleaned: bool,
}

/// A handoff the root domain made for one Space.
#[derive(Clone, Debug)]
pub struct Handoff {
    /// The account the handoff admits.
    pub account_id: Id,
    /// The host session behind it.
    pub host_session_id: Id,
}

/// A held maintenance lease. PostgreSQL holds a transaction-scoped advisory
/// lock until this value is dropped.
pub enum HostMaintenanceLock {
    /// The local backend has no cross-process coordinator.
    Local,
    /// The PostgreSQL singleton lease.
    #[cfg(feature = "postgres")]
    Postgres {
        _lease: sqlx::Transaction<'static, sqlx::Postgres>,
    },
}

/// A per-Space ownership-transfer serialization lock held across a Space's
/// `UserTransfer` or Cluster `depart_member`. PostgreSQL holds a dedicated
/// transaction-scoped advisory lock; SQLite uses the Hosting in-process lock.
pub enum HostSpaceTransferLock {
    /// The SQLite backend relies on the process-local transfer lock.
    Local,
    /// The PostgreSQL transaction holding the per-Space transfer advisory lock.
    #[cfg(feature = "postgres")]
    Postgres {
        /// The transaction upgraded to the directory lock on commit.
        transaction: sqlx::Transaction<'static, sqlx::Postgres>,
    },
}

/// A per-Space lifecycle serialization lock.
///
/// PostgreSQL holds it on the dedicated directory lock pool. The offline
/// departure path upgrades the same transaction to also hold the transfer and
/// directory locks, so it never waits on a second connection from the same
/// pool while the first is held.
pub enum HostSpaceLifecycleLock {
    /// The local backend relies on the Hosting in-process locks.
    Local,
    /// The PostgreSQL transaction holding the per-Space lifecycle advisory lock.
    #[cfg(feature = "postgres")]
    Postgres {
        /// The transaction that may be upgraded to the transfer and directory locks.
        transaction: sqlx::Transaction<'static, sqlx::Postgres>,
    },
}

impl HostSpaceLifecycleLock {
    /// Adds the ownership-transfer and directory advisory locks to this held
    /// lifecycle transaction and returns it as a directory lock.
    ///
    /// Takes the same locks in the same order as
    /// `HostStore::upgrade_transfer_to_directory_lock`, keeping one global lock
    /// order across Hosts: lifecycle -> transfer -> directory.
    pub async fn upgrade_to_transfer_and_directory_lock(
        self,
        space_id: Id,
    ) -> Result<HostSpaceDirectoryLock, HostError> {
        match self {
            Self::Local => {
                let _ = space_id;
                Ok(HostSpaceDirectoryLock::Local)
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { mut transaction } => {
                let space_str = space_id.to_string();
                {
                    let mut exec = DbExec::Postgres {
                        conn: &mut transaction,
                        space_id: None,
                    };
                    exec.lock(LockKey::HostSpaceTransfer(&space_str)).await?;
                    exec.lock(LockKey::HostSpaceDirectory(&space_str)).await?;
                }
                Ok(HostSpaceDirectoryLock::Postgres { transaction })
            }
        }
    }
}

/// The atomic result of syncing one Space's directory and checking/committing
/// a Membership departure under the per-Space directory lock.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum DepartLockedOutcome {
    /// The departure committed (or observed an idempotent self-leave).
    Departed(SpaceLeave),
    /// The target owns the Space after reconciliation and cannot depart.
    TargetIsOwner,
    /// The caller no longer holds Owner or Admin authority after reconciliation.
    CallerNotAuthorized,
    /// An Admin caller attempted to remove a non-Member (Admin or Owner).
    AdminCannotRemoveRole,
}

/// A per-Space directory reconciliation lock held from Record read through
/// Host write. PostgreSQL keeps it in one transaction so it is safe with
/// PgBouncer transaction pooling; SQLite uses the Hosting in-process lock.
pub enum HostSpaceDirectoryLock {
    /// The SQLite backend relies on the process-local ordering lock.
    Local,
    /// The PostgreSQL transaction that owns the Space's advisory lock.
    #[cfg(feature = "postgres")]
    Postgres {
        /// The transaction released after the directory write commits.
        transaction: sqlx::Transaction<'static, sqlx::Postgres>,
    },
}

pub(crate) enum StorePool {
    Sqlite(SqlitePool),
    #[cfg(feature = "postgres")]
    Postgres {
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
        directory_lock_pool: sqlx::PgPool,
    },
}

/// The deployment's accounts, sessions, and Space directory.
pub struct HostStore {
    pub(crate) pool: StorePool,
    subject_key: RwLock<Option<[u8; 32]>>,
    schema_version: i64,
    /// Bounded in-memory memo of recent Host Session touches.
    touch_cache: std::sync::Mutex<sessions::TouchCache>,
    /// Read transactions opened since the last reset, for query-count tests.
    #[cfg(any(test, feature = "test-support"))]
    read_count: std::sync::atomic::AtomicUsize,
}

/// Verifies the Host schema baseline version bounds before opening a store.
///
/// The Deployment startup path additionally verifies the joint Space + Host
/// schema; this Host-only admission keeps standalone recovery commands from
/// opening a database written by an incompatible build.
#[cfg(feature = "postgres")]
async fn verify_host_schema_version(control_pool: &sqlx::PgPool) -> Result<i64, HostError> {
    let (found, minimum): (i64, Option<i64>) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(control_pool)
            .await?;
    let current = SCHEMA_VERSION;
    let oldest = current - 2;
    if found > current {
        return Err(HostError::Invalid(format!(
            "host_schema schema version {found} is newer than this build supports ({current})"
        )));
    }
    if found < oldest {
        return Err(HostError::Invalid(format!(
            "host_schema schema version {found} is older than {oldest}; restore a supported backup or migrate it offline"
        )));
    }
    match minimum {
        Some(minimum) if minimum <= current => {}
        Some(minimum) => {
            return Err(HostError::Invalid(format!(
                "host_schema requires reader version {minimum}, newer than this build supports ({current})"
            )));
        }
        None if found < current => {
            return Err(HostError::Invalid(format!(
                "host_schema schema version {found} has no minimum reader version; restore a supported baseline or run owner-side schema setup"
            )));
        }
        None => {}
    }
    Ok(found)
}

impl HostStore {
    /// Returns the name of the active database backend (`sqlite` or `postgres`).
    #[must_use]
    pub(crate) fn backend_name(&self) -> &'static str {
        match &self.pool {
            StorePool::Sqlite(_) => "sqlite",
            #[cfg(feature = "postgres")]
            StorePool::Postgres { .. } => "postgres",
        }
    }

    /// Closes database connection pools exclusively owned by this store.
    ///
    /// On SQLite, awaiting pool close lets `sqlx`'s worker threads finish
    /// checkpointing and release `host.db` / WAL / SHM handles before the
    /// deployment directory is removed. On PostgreSQL, `pool` and
    /// `control_pool` may be shared with sibling subsystems or test fixtures,
    /// so only the store-owned `directory_lock_pool` is closed here.
    pub async fn close(&self) {
        match &self.pool {
            StorePool::Sqlite(pool) => pool.close().await,
            #[cfg(feature = "postgres")]
            StorePool::Postgres {
                directory_lock_pool,
                ..
            } => directory_lock_pool.close().await,
        }
    }

    /// Binds the Deployment HMAC key so every Membership write stores `subject`.
    pub fn set_subject_key(&self, key: [u8; 32]) {
        *self
            .subject_key
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(key);
    }

    pub(super) fn subject_for(&self, space_id: Id, account_id: Id) -> Option<String> {
        (*self
            .subject_key
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner()))
        .map(|key| pairwise_subject(&key, space_id, account_id))
    }

    pub async fn begin_read(&self) -> Result<DbRead, HostError> {
        #[cfg(any(test, feature = "test-support"))]
        self.read_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match &self.pool {
            StorePool::Sqlite(pool) => Ok(DbRead::acquire_sqlite(pool).await?),
            #[cfg(feature = "postgres")]
            StorePool::Postgres { pool, .. } => Ok(DbRead::acquire_postgres(pool).await?),
        }
    }

    /// Resets the read-transaction counter used by query-count tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn reset_read_count_for_test(&self) {
        self.read_count
            .store(0, std::sync::atomic::Ordering::SeqCst);
    }

    /// Returns the read transactions opened since the last reset.
    #[cfg(any(test, feature = "test-support"))]
    pub fn read_count_for_test(&self) -> usize {
        self.read_count.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(super) async fn begin_repeatable_read(&self) -> Result<DbTx, HostError> {
        match &self.pool {
            StorePool::Sqlite(pool) => Ok(DbTx::begin_sqlite_read(pool).await?),
            #[cfg(feature = "postgres")]
            StorePool::Postgres { pool, .. } => {
                Ok(DbTx::begin_postgres_repeatable_read(pool).await?)
            }
        }
    }

    pub(super) async fn begin_write(&self) -> Result<DbTx, HostError> {
        match &self.pool {
            StorePool::Sqlite(pool) => Ok(DbTx::begin_sqlite_immediate(pool).await?),
            #[cfg(feature = "postgres")]
            StorePool::Postgres { pool, .. } => Ok(DbTx::begin_postgres(pool).await?),
        }
    }

    /// Opens the deployment tables in the process-wide PostgreSQL pool.
    #[cfg(feature = "postgres")]
    #[cfg(any(test, feature = "test-support"))]
    pub async fn open_postgres(pool: sqlx::PgPool) -> Result<Self, HostError> {
        let control_pool = neha_sql::postgres::control_pool_from(&pool)
            .await
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        Self::open_postgres_with_control(pool, control_pool).await
    }

    /// Opens the deployment tables with an isolated control pool.
    #[cfg(feature = "postgres")]
    pub async fn open_postgres_with_control(
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
    ) -> Result<Self, HostError> {
        let schema_version = verify_host_schema_version(&control_pool).await?;
        // Tests open several Hosts and Pods in one process; sixteen idle lock
        // connections per Host multiplied across fixtures and exhausted the
        // shared PostgreSQL server. Production keeps its full pool.
        let directory_lock_connections = if cfg!(any(test, feature = "test-support")) {
            4
        } else {
            16
        };
        let directory_lock_pool = directory_lock_pool_with(
            control_pool.connect_options().as_ref().clone(),
            directory_lock_connections,
        )
        .await?;
        Ok(Self {
            pool: StorePool::Postgres {
                pool,
                control_pool,
                directory_lock_pool,
            },
            subject_key: RwLock::new(None),
            schema_version,
            touch_cache: std::sync::Mutex::new(sessions::TouchCache::default()),
            #[cfg(any(test, feature = "test-support"))]
            read_count: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// Acquires one Space's lifecycle-change advisory lock on the dedicated
    /// directory lock pool, matching `ControlPlane::space_change_lock`.
    ///
    /// The returned lock can be upgraded in place to the ownership-transfer
    /// and directory locks on the same transaction.
    pub async fn lock_space_lifecycle(
        &self,
        space_id: Id,
    ) -> Result<HostSpaceLifecycleLock, HostError> {
        #[cfg(feature = "postgres")]
        if matches!(&self.pool, StorePool::Postgres { .. }) {
            let transaction = self
                .lock_lifecycle_change(734_220_103, &space_id.to_string())
                .await?;
            return Ok(HostSpaceLifecycleLock::Postgres { transaction });
        }
        let _ = space_id;
        Ok(HostSpaceLifecycleLock::Local)
    }

    /// Replaces the directory lock pool with one of the given size for tests
    /// proving that nested locks cannot exhaust a small pool.
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    pub async fn set_directory_lock_pool_size_for_test(
        &mut self,
        max_connections: u32,
    ) -> Result<(), HostError> {
        let StorePool::Postgres {
            directory_lock_pool,
            ..
        } = &mut self.pool
        else {
            return Ok(());
        };
        let options = directory_lock_pool.connect_options().as_ref().clone();
        *directory_lock_pool = directory_lock_pool_with(options, max_connections).await?;
        Ok(())
    }

    /// Opens the deployment database under `root/host`.
    pub async fn open(root: &Path) -> Result<Self, HostError> {
        let pool = schema::open_sqlite(root).await?;
        Ok(Self {
            pool: StorePool::Sqlite(pool),
            subject_key: RwLock::new(None),
            schema_version: SCHEMA_VERSION,
            touch_cache: std::sync::Mutex::new(sessions::TouchCache::default()),
            #[cfg(any(test, feature = "test-support"))]
            read_count: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// Opens the deployment database under `root/host` without creating it or
    /// running migrations, for an offline recovery command.
    ///
    /// The Host must be stopped: accepting an older physical schema never
    /// upgrades it, and refusing a newer one keeps a recovery from writing a
    /// database this build does not understand.
    pub async fn open_offline(root: &Path) -> Result<Self, HostError> {
        let (pool, schema_version) = schema::open_sqlite_offline(root).await?;
        Ok(Self {
            pool: StorePool::Sqlite(pool),
            subject_key: RwLock::new(None),
            schema_version,
            touch_cache: std::sync::Mutex::new(sessions::TouchCache::default()),
            #[cfg(any(test, feature = "test-support"))]
            read_count: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// Replaces the active PostgreSQL pool for a connection-failure test.
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    pub fn set_pool_for_test(&mut self, pool: sqlx::PgPool) {
        match &mut self.pool {
            StorePool::Postgres { pool: current, .. } => *current = pool,
            StorePool::Sqlite(_) => unreachable!("the PostgreSQL login test requires PostgreSQL"),
        }
    }

    /// Opens a PostgreSQL deployment by URL for an offline recovery command.
    #[cfg(feature = "postgres")]
    pub async fn open_postgres_url(url: &str) -> Result<Self, HostError> {
        let pool = neha_sql::postgres::build_pool(url, None)
            .await
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        let control = neha_sql::postgres::control_pool_from(&pool)
            .await
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        Self::open_postgres_with_control(pool, control).await
    }

    /// Returns the Account one email or username names.
    pub(crate) async fn account_by_identifier(
        &self,
        identifier: &str,
    ) -> Result<Option<HostAccount>, HostError> {
        let identifier = identifier.trim();
        if identifier.contains('@') {
            // A Local username may itself contain '@' (for example a Windows
            // UPN), so an email-shaped identifier that is not an RFC email or
            // that names no email Account falls back to the username. Only a
            // real email hit wins; every other database error still surfaces.
            match self.account_by_email(identifier).await {
                Ok(Some((account, _))) => return Ok(Some(account)),
                Ok(None) | Err(HostError::InvalidEmail) => {}
                Err(error) => return Err(error),
            }
            Ok(self
                .account_by_username(identifier)
                .await?
                .map(|(account, _)| account))
        } else {
            Ok(self
                .account_by_username(identifier)
                .await?
                .map(|(account, _)| account))
        }
    }

    /// Returns the physical Host schema version observed at startup.
    #[must_use]
    pub fn schema_version(&self) -> i64 {
        self.schema_version
    }

    pub fn validate_signup(email: &str, display_name: &str) -> Result<(), HostError> {
        normalize_email(email)?;
        Self::validate_display_name(display_name)
    }

    /// Validates a Local username and display name.
    pub fn validate_local_signup(username: &str, display_name: &str) -> Result<(), HostError> {
        normalize_username(username)?;
        Self::validate_display_name(display_name)
    }

    fn validate_display_name(display_name: &str) -> Result<(), HostError> {
        let display_name = display_name.trim();
        if display_name.is_empty()
            || display_name.chars().count() > neha::identity::MAX_DISPLAY_NAME_CHARS
        {
            return Err(HostError::InvalidDisplayName);
        }
        Ok(())
    }
}

/// Builds the dedicated directory lock pool with bounded acquisition and
/// connection lifetimes.
#[cfg(feature = "postgres")]
async fn directory_lock_pool_with(
    options: sqlx::postgres::PgConnectOptions,
    max_connections: u32,
) -> Result<sqlx::PgPool, sqlx::Error> {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .idle_timeout(Duration::from_secs(60))
        .max_lifetime(Duration::from_secs(600))
        .connect_with(options)
        .await
}

/// Normalizes a username and rejects values that cannot identify an Account.
pub(crate) fn normalize_username(username: &str) -> Result<String, HostError> {
    if username != username.trim() {
        return Err(HostError::InvalidUsername(
            "a username has no leading or trailing whitespace",
        ));
    }
    if username.is_empty()
        || username.chars().count() > 64
        || username.chars().any(char::is_control)
    {
        return Err(HostError::InvalidUsername(
            "a username is 1 to 64 printable characters",
        ));
    }
    Ok(username.to_ascii_lowercase())
}

/// Normalizes and checks an email address.
pub(crate) fn normalize_email(email: &str) -> Result<String, HostError> {
    let email = email.trim().to_ascii_lowercase();
    if email.len() > 254
        || email
            .chars()
            .any(|character| character.is_whitespace() || character.is_ascii_control())
    {
        return Err(HostError::InvalidEmail);
    }
    let Some((local, domain)) = email.split_once('@') else {
        return Err(HostError::InvalidEmail);
    };
    if domain.contains('@') || !is_email_local(local) {
        return Err(HostError::InvalidEmail);
    }
    let Some((labels, tld)) = domain.rsplit_once('.') else {
        return Err(HostError::InvalidEmail);
    };
    if !is_email_label(tld)
        || tld.len() < 2
        || !tld.bytes().all(|byte| byte.is_ascii_alphabetic())
        || !labels.split('.').all(is_email_label)
    {
        return Err(HostError::InvalidEmail);
    }
    Ok(email)
}

/// The RFC 5322 `atext` punctuation, plus the dot that separates local words.
const EMAIL_LOCAL_PUNCTUATION: &str = "!#$%&'*+-/=?^_`{|}~.";

fn is_email_local(local: &str) -> bool {
    !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || EMAIL_LOCAL_PUNCTUATION.as_bytes().contains(&byte)
        })
}

fn is_email_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Validates an optional Space invitation label before trimming spaces.
pub(crate) fn normalize_invitation_label(label: Option<&str>) -> Result<Option<String>, HostError> {
    let Some(label) = label else {
        return Ok(None);
    };
    if label.chars().any(is_unprintable) {
        return Err(HostError::Invalid(
            "an invitation label is 1 to 64 printable characters".to_owned(),
        ));
    }
    let label = label.trim();
    if label.is_empty() || label.chars().count() > 64 {
        return Err(HostError::Invalid(
            "an invitation label is 1 to 64 printable characters".to_owned(),
        ));
    }
    Ok(Some(label.to_owned()))
}

fn is_unprintable(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
                | '\u{061C}'
        )
}

#[cfg(test)]
mod normalize_email_tests {
    use super::{HostError, normalize_email};

    fn assert_invalid(raw: &str) {
        assert!(
            matches!(normalize_email(raw), Err(HostError::InvalidEmail)),
            "{raw:?} must be refused as an email address"
        );
    }

    #[test]
    fn accepts_addresses_with_a_plausible_local_part_and_domain() {
        assert_eq!(
            normalize_email("Alice+tag@Example.COM").expect("the address"),
            "alice+tag@example.com",
            "a sub-address survives normalization verbatim"
        );
        for raw in ["a.b@sub.example.test", "a@b.co", " user@example.com "] {
            assert!(normalize_email(raw).is_ok(), "{raw:?} is a usable address");
        }
        assert_eq!(
            normalize_email(" user@example.com ").expect("the address"),
            "user@example.com",
            "surrounding whitespace is trimmed"
        );
    }

    #[test]
    fn accepts_the_longest_address() {
        let local = "x".repeat(64);
        let domain = format!("{}.{}.{}", "a".repeat(63), "b".repeat(63), "c".repeat(61));
        let raw = format!("{local}@{domain}");
        assert_eq!(
            raw.len(),
            254,
            "the fixture is the longest accepted address"
        );
        assert!(normalize_email(&raw).is_ok());
    }

    #[test]
    fn refuses_malformed_addresses() {
        let too_long_domain = format!("{}.{}.{}", "a".repeat(63), "b".repeat(63), "c".repeat(62));
        let too_long_local = format!("{}@example.com", "a".repeat(65));
        let too_long = format!("{}@{too_long_domain}", "x".repeat(64));
        assert_eq!(too_long.len(), 255, "the fixture is one byte too long");
        for raw in [
            "a@b@c.com",
            "user@localhost",
            "example.com",
            ".a@example.com",
            "a.@example.com",
            "a..b@example.com",
            "a@-b.com",
            "a@b-.com",
            "a@b.c",
            "a@b..com",
            "a@.example.com",
            "a@example.com.",
            "a\u{7}b@example.com",
            "a b@example.com",
            "",
            "@example.com",
            "a@",
            "a@b",
            "a@b.com!",
            &too_long_local,
            &too_long,
        ] {
            assert_invalid(raw);
        }
    }
}

#[cfg(test)]
mod normalize_email_proptests {
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::{HostError, normalize_email};

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 128,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_006a),
            ..ProptestConfig::default()
        }
    }

    fn valid_label() -> impl Strategy<Value = String> {
        prop_oneof![
            "[a-zA-Z0-9]{1,12}",
            ("[a-zA-Z0-9]", "[a-zA-Z0-9-]{0,10}", "[a-zA-Z0-9]")
                .prop_map(|(a, m, b)| format!("{a}{m}{b}")),
        ]
    }

    fn valid_local_word() -> impl Strategy<Value = String> {
        "[a-zA-Z0-9!#$%&'*+/=?^_`{|}~-]{1,12}"
    }

    /// Mixes raw noise with structured valid/near-valid addresses so `Ok`
    /// invariants and idempotency are heavily exercised alongside fuzz rejections.
    fn mixed_email_input() -> impl Strategy<Value = String> {
        prop_oneof![
            "[a-zA-Z0-9@.+_\\- \t\n\x00-\x1f]{0,90}",
            (
                "[ \t]{0,2}",
                prop::collection::vec(valid_local_word(), 1..=3),
                prop::collection::vec(valid_label(), 1..=3),
                "[a-zA-Z]{2,8}",
                "[ \t]{0,2}",
            )
                .prop_map(|(lead, locals, labels, tld, trail)| {
                    format!(
                        "{lead}{}@{}.{tld}{trail}",
                        locals.join("."),
                        labels.join(".")
                    )
                }),
        ]
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn accepted_emails_obey_rfc_bounds_and_are_idempotent(
            raw in mixed_email_input(),
        ) {
            if let Ok(norm) = normalize_email(&raw) {
                prop_assert!(norm.len() <= 254);
                prop_assert_eq!(&norm, &norm.to_ascii_lowercase());
                prop_assert_eq!(&norm, norm.trim());
                prop_assert!(!norm.chars().any(|c| c.is_whitespace() || c.is_ascii_control()));
                let (local, domain) = norm.split_once('@').expect("normalized email has @");
                prop_assert!(!domain.contains('@'));
                prop_assert!(!local.is_empty() && local.len() <= 64);
                prop_assert!(!local.starts_with('.') && !local.ends_with('.') && !local.contains(".."));
                let (_, tld) = domain.rsplit_once('.').expect("normalized domain has TLD");
                prop_assert!(tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic()));
                for label in domain.split('.') {
                    prop_assert!(!label.is_empty() && label.len() <= 63);
                    prop_assert!(!label.starts_with('-') && !label.ends_with('-'));
                }
                // Idempotent fixed point.
                prop_assert_eq!(normalize_email(&norm).ok(), Some(norm));
            }
        }

        #[test]
        fn valid_generated_emails_normalize_to_trimmed_lowercase(
            local_parts in prop::collection::vec(valid_local_word(), 1..=3),
            labels in prop::collection::vec(valid_label(), 1..=3),
            tld in "[a-zA-Z]{2,8}",
            lead_ws in "[ \t]{0,3}",
            trail_ws in "[ \t]{0,3}",
        ) {
            let local = local_parts.join(".");
            let domain = format!("{}.{tld}", labels.join("."));
            let raw = format!("{lead_ws}{local}@{domain}{trail_ws}");
            if local.len() <= 64 && local.len() + 1 + domain.len() <= 254 {
                let expected = format!("{}@{}", local.to_ascii_lowercase(), domain.to_ascii_lowercase());
                prop_assert_eq!(normalize_email(&raw).ok(), Some(expected));
            }
        }

        #[test]
        fn malformed_structural_variants_are_always_rejected(
            local in "[a-z]{1,8}",
            domain in "[a-z]{1,8}",
            tld in "[a-z]{2,5}",
        ) {
            for bad in [
                format!(".{local}@{domain}.{tld}"),
                format!("{local}.@{domain}.{tld}"),
                format!("{local}..x@{domain}.{tld}"),
                format!("{local}@{domain}@{tld}.com"),
                format!("{local}@-{domain}.{tld}"),
                format!("{local}@{domain}-.{tld}"),
                format!("{local}@{domain}.a"),
                format!("{local}@{domain}.12"),
                format!("{local} {local}@{domain}.{tld}"),
            ] {
                prop_assert!(
                    matches!(normalize_email(&bad), Err(HostError::InvalidEmail)),
                    "accepted {:?}",
                    bad
                );
            }
        }
    }
}
