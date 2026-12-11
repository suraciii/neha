//! The deployment's own database seam: Accounts, Sessions, and Spaces.
//!
//! This database is the hosting layer's authority. A Space never reads it; it
//! learns only the narrow facts a delegated session needs.

use std::collections::{BTreeSet, HashMap};
use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::future::BoxFuture;
use hmac::{Hmac, KeyInit as _, Mac as _};
use neha::id::Id;
use neha::seq::Seq;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection as _, Row as _, SqliteConnection};
use thiserror::Error;
use ts_rs::TS;

pub(crate) mod host_rows;
#[cfg(feature = "postgres")]
pub(crate) mod postgres;
#[cfg(test)]
mod security_tests;
pub(crate) mod sqlite;

pub(crate) use crate::identity::{
    normalize_code as normalize_device_code, random_code as random_device_code,
};
pub(crate) use sqlite::{
    canonical_invitation_token, hash_token, random_token, space_invitation_code_purpose,
};

/// Makes a 16-byte URL-safe device identifier.
pub(crate) fn random_device_id() -> String {
    crate::identity::random_base64(16)
}

/// Returns the digest that binds a device code without retaining it.
pub(crate) fn device_code_hash(code: &str) -> [u8; 32] {
    hash_token(&normalize_device_code(code))
}

/// Derives the bearer token for one invitation from its immutable id and the
/// Deployment key. Retrying the same live label and creator can therefore
/// return the same link without storing plaintext or making tokens guessable.
pub(crate) fn space_invitation_token(key: &[u8; 32], invitation: Id) -> Result<String, HostError> {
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
pub(crate) fn pairwise_subject(key: &[u8; 32], space: Id, account: Id) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("an HMAC key");
    mac.update(space.to_string().as_bytes());
    mac.update(b"\0");
    mac.update(account.to_string().as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// The file the deployment database lives in.
pub const DATABASE_FILE: &str = "host.db";

/// The schema version this build writes.
pub const SCHEMA_VERSION: i64 = 12;

/// The Host tables whose rows can authenticate a Client or Worker.
///
/// A restore keeps Accounts and the credentials that belong to them (password,
/// passkeys, Authenticators), but a Session, one-use code, handoff, invitation,
/// operator token, or in-flight device login issued before the backup must not
/// survive it.
const RESTORED_CREDENTIAL_TABLES: [&str; 8] = [
    "sessions",
    "space_sessions",
    "handoffs",
    "operator_tokens",
    "email_codes",
    "account_invitations",
    "space_invitations",
    "device_logins",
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

/// Returns the Host schema version this process presents during a PostgreSQL
/// mixed-version rollout.
#[must_use]
#[cfg(feature = "postgres")]
pub fn build_schema_version() -> i64 {
    let space = crate::schema::build_schema_version();
    (SCHEMA_VERSION - (crate::schema::SCHEMA_VERSION - space)).max(1)
}

/// How long a logically deleted Space remains restorable on disk.
pub const DELETED_SPACE_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The default number of Accounts one Space invitation admits.
pub const DEFAULT_SPACE_INVITATION_MAX_USES: u32 = 1;

/// The largest finite use cap a Space invitation accepts (`0` means unlimited).
pub const MAX_SPACE_INVITATION_MAX_USES: u32 = 10_000;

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
    /// A Space invitation has already been used or revoked.
    #[error("the invitation is no longer pending")]
    InvitationNotPending,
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
}

/// Global Deployment hosted-Model billing and admission configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostDeploymentConfig {
    /// Global emergency pause for all Deployment hosted Models.
    pub managed_models_paused: bool,
    /// Hourly rate for worker-backed Hosted Computers in micro-USD (`0` = Free).
    #[serde(default)]
    pub hosted_compute_rate_micro_usd_per_hour: u64,
    /// Whether an Operator has explicitly configured the hourly rate.
    ///
    /// While false, `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR` supplies the
    /// default rate; an explicit `0` is Free and never overridden.
    #[serde(default)]
    pub hosted_compute_rate_configured: bool,
    /// Global emergency pause for new Hosted Compute sessions.
    #[serde(default)]
    pub hosted_compute_paused: bool,
    /// Automatic one-time initial credit per Account's first Space, in micro-USD.
    pub default_initial_credit_micro_usd: u64,
    /// Operator's recommended default Deployment Model, if set.
    pub default_model_id: Option<Id>,
    /// Operator override for who may self-register (`None` follows environment default).
    pub registration_mode: Option<crate::config::RegistrationMode>,
    /// Operator override for the Space quota granted to self-registered Accounts.
    pub default_space_quota: Option<u32>,
    /// Last update timestamp in Unix microseconds.
    pub updated_at: i64,
}

impl HostDeploymentConfig {
    /// Applies the startup environment default for the Hosted Compute rate when
    /// the Operator has never explicitly configured one.
    #[must_use]
    pub fn with_environment_rate_default(self) -> Self {
        if self.hosted_compute_rate_configured {
            return self;
        }
        let raw = std::env::var("NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        self.with_rate_default(raw.as_deref())
    }

    /// Applies one raw default rate only while no rate is explicitly configured.
    ///
    /// Crate-visible so the migration tests can prove a legacy explicit rate
    /// stays authoritative without mutating the process environment.
    #[must_use]
    pub(crate) fn with_rate_default(mut self, raw: Option<&str>) -> Self {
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
            Ok(rate) => self.hosted_compute_rate_micro_usd_per_hour = rate,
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

    /// Returns the configuration the authoritative write path persists.
    ///
    /// An unconfigured rate only ever enters memory from
    /// `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR` (or a stale row); persisting it
    /// would freeze the current environment value as if the Operator chose it.
    /// Both the SQLite and PostgreSQL `set_deployment_config` implementations
    /// normalize here so admission-setting and billing writes share one rule.
    #[must_use]
    pub(crate) fn normalized_for_persistence(mut self) -> Self {
        if !self.hosted_compute_rate_configured {
            self.hosted_compute_rate_micro_usd_per_hour = 0;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::HostDeploymentConfig;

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

/// One Space's Deployment hosted credit pool balance.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct HostSpaceCreditRecord {
    pub space_id: Id,
    pub granted_micro_usd: u64,
    pub spent_micro_usd: u64,
    /// Consumed Deployment spend attributable to Hosted Compute in micro-USD.
    pub compute_spent_micro_usd: u64,
    pub suspended: bool,
    pub updated_at: i64,
}

/// One immutable audit entry in `host_space_credit_grants`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostSpaceCreditGrant {
    pub id: Id,
    pub space_id: Id,
    pub kind: String,
    pub amount_micro_usd: i64,
    pub note: Option<String>,
    pub created_by: Option<Id>,
    pub created_at: i64,
}

/// One idempotent Deployment Model usage debit recorded in `host_deployment_usage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostDeploymentUsageRow {
    pub id: Id,
    pub idempotency_key: String,
    pub space_id: Id,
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
}

/// The Account bound by one device-code approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceApproval {
    /// The Account whose ordinary Host Session was created.
    pub account: HostAccount,
    /// Whether this answer replays an earlier approval by the same Account.
    pub already_bound: bool,
}

/// One account of the deployment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostAccount {
    /// The account identifier.
    pub id: Id,
    /// The address the User signs in with.
    pub email: Option<String>,
    /// The Local username the User signs in with, folded to ASCII lowercase.
    ///
    /// A credential saved before the field existed reads as absent.
    #[serde(default)]
    pub username: Option<String>,
    /// Whether the Account has verified control of its email address.
    ///
    /// A credential saved before the field existed reads as unverified.
    #[serde(default)]
    pub email_verified: bool,
    /// The name the Account shows.
    pub display_name: String,
    /// Whether the account runs the deployment.
    pub is_operator: bool,
    /// How many new Spaces the account may own.
    ///
    /// A credential saved before the field existed reads as zero.
    #[serde(default)]
    pub space_quota: u32,
    /// Whether the Account may sign in.
    ///
    /// A credential saved before the field existed reads as active.
    #[serde(default = "active_status")]
    pub status: String,
    /// When the account was made.
    ///
    /// A credential saved before the field existed reads as the epoch.
    #[serde(default)]
    pub created_at: i64,
}

/// The status of an Account the Control Plane admits.
fn active_status() -> String {
    "active".to_owned()
}

/// One Account invitation, without its bearer token.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostInvitation {
    /// The invitation identifier.
    pub id: Id,
    /// The Space quota it grants.
    pub quota: u32,
    /// The Operator who made it.
    pub created_by: Id,
    /// When it was made.
    pub created_at: i64,
    /// When it stops being valid.
    pub expires_at: i64,
    /// When an Account consumed it.
    pub used_at: Option<i64>,
    /// The Account that consumed it.
    pub used_by: Option<Id>,
    /// Whether its lifetime has ended.
    pub expires: bool,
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

/// One Space in the deployment directory.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostSpace {
    /// The immutable identifier.
    pub id: Id,
    /// The subdomain prefix.
    pub address: String,
    /// The name a person reads.
    pub name: String,
    /// The account that owns it.
    pub owner_account_id: Id,
    /// `creating`, `active`, `disabled`, or `deleted`.
    pub status: String,
    /// When it was made.
    pub created_at: i64,
    /// When it was deleted, or `None` while it is available.
    pub deleted_at: Option<i64>,
    /// Certified Space Record roster sequence last reconciled into this Host row.
    #[serde(default, skip_serializing)]
    #[ts(skip)]
    pub directory_synced_seq: Option<Seq>,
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

/// One invitation to join a Space, without its token.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostSpaceInvitation {
    /// The invitation identifier.
    pub id: Id,
    /// The Space it admits the Account to.
    pub space_id: Id,
    /// The Space Owner who made it.
    pub created_by: Id,
    /// When it was made.
    pub created_at: i64,
    /// When it stops being valid.
    pub expires_at: i64,
    /// When an Account consumed it.
    pub used_at: Option<i64>,
    /// The Account that consumed it.
    pub used_by: Option<Id>,
    /// When the Owner revoked it.
    pub revoked_at: Option<i64>,
    /// The optional human-readable note carried beside the invitation.
    pub label: Option<String>,
    /// Maximum distinct Accounts this invitation may admit (`0` = unlimited).
    pub max_uses: u32,
    /// How many Accounts have consumed this invitation so far.
    pub use_count: u32,
}

/// The lifecycle of one Space invitation.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "snake_case")]
pub enum SpaceInvitationStatus {
    /// Unused, unrevoked, and unexpired.
    Pending,
    /// Consumed by an Account.
    Used,
    /// Its lifetime ended before consumption.
    Expired,
    /// Withdrawn by the Space Owner.
    Revoked,
}

/// The Owner-facing metadata of one Space invitation, without its token.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostSpaceInvitationSummary {
    /// The invitation identifier.
    pub id: Id,
    /// The Space Owner who made it.
    pub created_by: Id,
    /// When it was made.
    pub created_at: i64,
    /// When it stops being valid.
    pub expires_at: i64,
    /// When an Account consumed it.
    pub used_at: Option<i64>,
    /// When the Owner revoked it.
    pub revoked_at: Option<i64>,
    /// The optional human-readable note carried beside the invitation.
    pub label: Option<String>,
    /// Maximum distinct Accounts this invitation may admit (`0` = unlimited).
    pub max_uses: u32,
    /// How many Accounts have consumed this invitation so far.
    pub use_count: u32,
    /// The invitation's current lifecycle.
    pub status: SpaceInvitationStatus,
}

impl HostSpaceInvitation {
    /// Returns whether this invitation has reached its use cap.
    #[must_use]
    pub fn is_exhausted(&self) -> bool {
        self.used_at.is_some() || (self.max_uses > 0 && self.use_count >= self.max_uses)
    }

    pub(crate) fn status(&self, now: i64) -> SpaceInvitationStatus {
        if self.revoked_at.is_some() {
            SpaceInvitationStatus::Revoked
        } else if self.is_exhausted() {
            SpaceInvitationStatus::Used
        } else if self.expires_at <= now {
            SpaceInvitationStatus::Expired
        } else {
            SpaceInvitationStatus::Pending
        }
    }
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

pub trait HostBackend: Send + Sync {
    fn has_accounts(&self) -> BoxFuture<'_, Result<bool, HostError>>;
    fn create_account<'a>(
        &'a self,
        email: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        is_operator: bool,
        space_quota: u32,
    ) -> BoxFuture<'a, Result<HostAccount, HostError>>;
    /// Creates one Local Account with a case-folded username and no email.
    fn create_local_account<'a>(
        &'a self,
        username: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        is_operator: bool,
        space_quota: u32,
    ) -> BoxFuture<'a, Result<HostAccount, HostError>>;
    fn claim_operator<'a>(
        &'a self,
        token_hash: &'a [u8; 32],
        email: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        space_quota: u32,
    ) -> BoxFuture<'a, Result<HostAccount, HostError>>;
    /// Claims the first Local Operator in one write transaction.
    fn claim_local_operator<'a>(
        &'a self,
        token_hash: &'a [u8; 32],
        username: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        space_quota: u32,
    ) -> BoxFuture<'a, Result<HostAccount, HostError>>;
    fn setup_ready<'a>(&'a self, token_hash: &'a [u8; 32]) -> BoxFuture<'a, Result<(), HostError>>;
    fn account_by_email<'a>(
        &'a self,
        email: &'a str,
    ) -> BoxFuture<'a, Result<Option<(HostAccount, String)>, HostError>>;
    /// Returns the Account one username names, with its password hash.
    fn account_by_username<'a>(
        &'a self,
        username: &'a str,
    ) -> BoxFuture<'a, Result<Option<(HostAccount, String)>, HostError>>;
    fn create_email_code<'a>(
        &'a self,
        purpose: &'a str,
        email: &'a str,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<String, HostError>>;
    fn consume_email_code<'a>(
        &'a self,
        purpose: &'a str,
        email: &'a str,
        code: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    fn verify_account_email<'a>(
        &'a self,
        account_id: Id,
        email: &'a str,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<HostAccount>, HostError>>;
    fn check_email_code<'a>(
        &'a self,
        purpose: &'a str,
        email: &'a str,
        code: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    fn set_password_hash<'a>(
        &'a self,
        account_id: Id,
        password_hash: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    /// Replaces a password and clears every credential derived from the old
    /// one in one transaction. `None` means no such Account.
    fn recover_password_offline<'a>(
        &'a self,
        account: Id,
        password_hash: &'a str,
    ) -> BoxFuture<'a, Result<Option<OfflineRecovery>, HostError>>;
    /// Removes an Authenticator and clears every Session and handoff in one
    /// transaction. `None` means no such Account.
    fn recover_authenticator_offline(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<OfflineRecovery>, HostError>>;

    fn account(&self, account: Id) -> BoxFuture<'_, Result<Option<HostAccount>, HostError>>;
    fn operator_account(&self) -> BoxFuture<'_, Result<Option<HostAccount>, HostError>>;
    fn all_accounts(&self) -> BoxFuture<'_, Result<Vec<HostAccount>, HostError>>;
    fn account_labels_by_ids<'a>(
        &'a self,
        ids: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, String>, HostError>>;
    fn set_account_status<'a>(
        &'a self,
        id: Id,
        status: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    fn create_account_invitation(
        &self,
        created_by: Id,
        quota: u32,
        ttl: Duration,
    ) -> BoxFuture<'_, Result<(String, HostInvitation), HostError>>;
    fn list_account_invitations(&self) -> BoxFuture<'_, Result<Vec<HostInvitation>, HostError>>;
    fn revoke_account_invitation(&self, id: Id) -> BoxFuture<'_, Result<bool, HostError>>;
    fn live_invitation_quota<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<u32>, HostError>>;
    #[allow(clippy::too_many_arguments)]
    fn redeem_account_invitation<'a>(
        &'a self,
        token: &'a str,
        email: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        session_hash: &'a [u8; 32],
        email_code: Option<&'a str>,
        require_code: bool,
    ) -> BoxFuture<'a, Result<HostAccount, HostError>>;
    fn accept_account_invitation<'a>(
        &'a self,
        token: &'a str,
        account_id: Id,
    ) -> BoxFuture<'a, Result<(HostAccount, bool), HostError>>;
    fn disable_account(&self, id: Id) -> BoxFuture<'_, Result<Vec<Id>, HostError>>;
    fn create_session_checked<'a>(
        &'a self,
        account: Id,
        password_hash: &'a str,
        kind: &'a str,
        name: &'a str,
        token_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<HostSession, HostError>>;
    /// Adds one passkey for a live Session, enforcing the Account's limit.
    fn add_passkey<'a>(
        &'a self,
        account: Id,
        session: Id,
        credential_id: &'a [u8],
        passkey_json: &'a str,
        name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<HostPasskey, HostError>>;
    /// Returns one Account's passkeys, newest first.
    fn passkeys(&self, account: Id) -> BoxFuture<'_, Result<Vec<HostPasskey>, HostError>>;
    /// Returns passkey metadata with live Session counts.
    fn passkey_views(
        &self,
        account: Id,
        current_session: Id,
    ) -> BoxFuture<'_, Result<Vec<crate::passkey::PasskeyView>, HostError>>;
    /// Renames one of an Account's passkeys.
    fn rename_passkey<'a>(
        &'a self,
        account: Id,
        session: Id,
        credential_id: &'a [u8],
        name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    /// Removes a passkey and every Session it signed in, with their Spaces.
    fn remove_passkey<'a>(
        &'a self,
        account: Id,
        credential_id: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<SessionRevocation>, HostError>>;
    /// Re-reads and updates a verified credential while inserting its Session.
    #[allow(clippy::too_many_arguments)]
    fn finish_passkey_sign_in<'a>(
        &'a self,
        account: Id,
        credential_id: &'a [u8],
        kind: &'a str,
        name: &'a str,
        token_hash: &'a [u8; 32],
        update: HostPasskeyUpdate<'a>,
    ) -> BoxFuture<'a, Result<HostSession, HostError>>;
    /// Returns one Account's sealed Authenticator row.
    fn authenticator(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<HostAuthenticator>, HostError>>;
    /// Stores a waiting seed only when the Account has no seed yet.
    fn put_authenticator<'a>(
        &'a self,
        account: Id,
        sealed_seed: &'a [u8],
        updated_at: i64,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    /// Confirms the same waiting seed and consumes its step atomically.
    fn confirm_authenticator<'a>(
        &'a self,
        account: Id,
        sealed_seed: &'a [u8],
        step: u64,
        updated_at: i64,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    /// Removes the exact seed a current code authorized, or resets another
    /// Account when both the seed and step are absent.
    fn remove_authenticator<'a>(
        &'a self,
        account: Id,
        sealed_seed: Option<&'a [u8]>,
        step: Option<u64>,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    /// Returns whether an Account has a confirmed Authenticator.
    fn has_authenticator(&self, account: Id) -> BoxFuture<'_, Result<bool, HostError>>;
    /// Returns every Account with a confirmed Authenticator.
    fn confirmed_authenticators(&self) -> BoxFuture<'_, Result<Vec<Id>, HostError>>;
    /// Completes a password-plus-code sign-in while checking the password,
    /// sealed seed, and unconsumed step under one write lock.
    #[allow(clippy::too_many_arguments)]
    fn finish_authenticator_sign_in<'a>(
        &'a self,
        account: Id,
        password_hash: &'a str,
        sealed_seed: &'a [u8],
        step: u64,
        kind: &'a str,
        name: &'a str,
        token_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<HostSession, HostError>>;
    /// Starts a device login, retaining only the CLI's digests.
    #[allow(clippy::too_many_arguments)]
    fn begin_device_login<'a>(
        &'a self,
        now: i64,
        client: &'a str,
        token_hash: &'a [u8; 32],
        poll_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<DeviceLoginStart, HostError>>;
    /// Polls one device login with its plaintext polling secret.
    fn poll_device_login<'a>(
        &'a self,
        device: &'a str,
        secret: &'a str,
        now: i64,
    ) -> BoxFuture<'a, Result<Option<DeviceLoginState>, HostError>>;
    /// Previews a pending code without claiming it.
    fn preview_device_login<'a>(
        &'a self,
        code: &'a str,
        now: i64,
    ) -> BoxFuture<'a, Result<Option<DeviceLoginPreview>, HostError>>;
    /// Claims a code and inserts its token as an ordinary CLI Session.
    fn approve_device_login<'a>(
        &'a self,
        code: &'a str,
        account: Id,
        now: i64,
    ) -> BoxFuture<'a, Result<Option<DeviceApproval>, HostError>>;
    /// Returns an unexpired approval already bound to this Account and code.
    fn device_approval<'a>(
        &'a self,
        code: &'a str,
        account: Id,
        now: i64,
    ) -> BoxFuture<'a, Result<Option<DeviceApproval>, HostError>>;
    /// Declines a pending code.
    fn deny_device_login<'a>(
        &'a self,
        code: &'a str,
        now: i64,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    fn create_session<'a>(
        &'a self,
        account: Id,
        kind: &'a str,
        name: &'a str,
        token_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<HostSession, HostError>>;
    fn authenticate<'a>(
        &'a self,
        token_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<Option<(HostAccount, HostSession)>, HostError>>;
    /// Returns every live Session of one Account, oldest first.
    fn sessions_for(&self, account: Id) -> BoxFuture<'_, Result<Vec<HostSession>, HostError>>;
    fn session_active(&self, session: Id) -> BoxFuture<'_, Result<bool, HostError>>;
    /// Returns live Space credentials with their Host Sessions and Memberships.
    fn live_space_sessions(&self, space_id: Id) -> BoxFuture<'_, Result<Vec<(Id, Id)>, HostError>>;
    /// Returns live Space credential Host Session ids for one Account in one Space.
    fn live_space_sessions_for_account(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, HostError>>;
    /// Returns the live Account a Host Session admits to one active Space.
    fn host_session_account(
        &self,
        space_id: Id,
        host_session_id: Id,
    ) -> BoxFuture<'_, Result<Option<Id>, HostError>>;
    fn space_session_account(
        &self,
        space_id: Id,
        host_session_id: Id,
    ) -> BoxFuture<'_, Result<Option<Id>, HostError>>;
    fn space_member_present(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>>;
    fn space_member_active(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>>;
    /// Indexed O(1) active-Member check by `(space_id, subject)`.
    /// Returns `Some(true)` if active, `Some(false)` if departed/disabled/inactive,
    /// or `None` when no `space_members` row carries `subject`.
    fn member_active_by_subject<'a>(
        &'a self,
        space_id: Id,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<Option<bool>, HostError>>;
    /// Indexed O(1) lookup of one active Member's Account id by `(space_id, subject)`.
    fn account_by_space_subject<'a>(
        &'a self,
        space_id: Id,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<Option<Id>, HostError>>;
    /// Indexed batch lookup of `(subject -> account_id)` for one Space, including
    /// departed Members for directory reconciliation.
    fn accounts_by_space_subjects<'a>(
        &'a self,
        space_id: Id,
        subjects: &'a [&'a str],
    ) -> BoxFuture<'a, Result<HashMap<String, Id>, HostError>>;
    /// Indexed O(1) lookup of active `(space_id, account_id)` memberships matching `subject`.
    fn spaces_by_subject<'a>(
        &'a self,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<Vec<(Id, Id)>, HostError>>;
    /// Returns Account ids in `space_members` for `space_id` whose `subject` is `NULL`.
    fn unbackfilled_space_member_accounts(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, HostError>>;
    /// Returns active Space ids that still contain at least one `space_members` row with `subject IS NULL`.
    fn spaces_with_unbackfilled_subjects(&self) -> BoxFuture<'_, Result<Vec<Id>, HostError>>;
    /// Lazily populates `space_members.subject` for rows where `subject IS NULL`.
    fn set_space_member_subjects<'a>(
        &'a self,
        space_id: Id,
        subjects: &'a [(Id, String)],
    ) -> BoxFuture<'a, Result<usize, HostError>>;
    fn pending_member_cleanup_generation(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<Option<i64>, HostError>>;
    fn space_membership_exists(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>>;
    fn revoke_session(
        &self,
        session: Id,
    ) -> BoxFuture<'_, Result<Option<SessionRevocation>, HostError>>;
    /// Revokes one Session only when its Account matches the caller.
    fn revoke_session_for_account(
        &self,
        account: Id,
        session: Id,
    ) -> BoxFuture<'_, Result<Option<SessionRevocation>, HostError>>;
    fn touch_session(&self, session: Id) -> BoxFuture<'_, Result<(), HostError>>;
    fn revoke_all(&self, account: Id) -> BoxFuture<'_, Result<(), HostError>>;
    fn revoke_all_for_caller(
        &self,
        account: Id,
        caller: Id,
    ) -> BoxFuture<'_, Result<Option<SessionRevocation>, HostError>>;
    /// Returns one Account's stored password hash.
    fn account_password_hash(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<String>, HostError>>;
    /// Replaces a password hash only if it still matches the expected value,
    /// and revokes every Session except the caller in the same transaction.
    fn set_password_and_revoke<'a>(
        &'a self,
        account: Id,
        caller: Id,
        expected_old_hash: &'a str,
        new_password_hash: &'a str,
    ) -> BoxFuture<'a, Result<Option<SessionRevocation>, HostError>>;
    fn spaces_for_account(&self, account: Id) -> BoxFuture<'_, Result<Vec<HostSpace>, HostError>>;
    fn leave_space(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<SpaceLeave, HostError>>;
    fn remove_space_member(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<SpaceLeave, HostError>>;
    fn complete_space_member_cleanup(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<(), HostError>>;
    fn pending_space_member_cleanups(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Vec<(Id, i64)>, HostError>>;
    fn spaces_with_pending_member_cleanups(&self) -> BoxFuture<'_, Result<Vec<Id>, HostError>>;
    fn spaces_for_owner(&self, account: Id) -> BoxFuture<'_, Result<Vec<HostSpace>, HostError>>;
    fn space_membership(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<Option<String>, HostError>>;
    /// Replaces one Space's cached directory and, for a single-Space Deployment,
    /// makes its Owner the only Operator in the same transaction, advancing
    /// `directory_synced_seq` when `synced_seq` is known.
    fn apply_space_directory<'a>(
        &'a self,
        space_id: Id,
        owner: Id,
        roles: &'a [(Id, &'a str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
    ) -> BoxFuture<'a, Result<(), HostError>>;
    fn space_role(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<Option<String>, HostError>>;
    fn space_members(&self, space_id: Id)
    -> BoxFuture<'_, Result<Vec<HostSpaceMember>, HostError>>;
    fn space_member_accounts(&self, space_id: Id) -> BoxFuture<'_, Result<Vec<Id>, HostError>>;
    fn ensure_space_member<'a>(
        &'a self,
        space_id: Id,
        account_id: Id,
        role: &'a str,
    ) -> BoxFuture<'a, Result<(), HostError>>;
    fn create_space_invitation<'a>(
        &'a self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&'a str>,
        max_uses: u32,
    ) -> BoxFuture<'a, Result<(String, HostSpaceInvitation), HostError>>;
    /// Creates an invitation for an explicit request id, or returns its
    /// redacted stored answer when that request is replayed.
    #[allow(clippy::too_many_arguments)]
    fn create_space_invitation_idempotent<'a>(
        &'a self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&'a str>,
        max_uses: u32,
        requested_id: Option<Id>,
        token_key: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<(Option<String>, HostSpaceInvitation), HostError>>;
    fn list_space_invitations(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Vec<HostSpaceInvitationSummary>, HostError>>;
    fn revoke_space_invitation(
        &self,
        space_id: Id,
        invitation_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>>;
    fn space_invitation<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<HostSpaceInvitation>, HostError>>;
    fn live_space_invitation<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<HostSpaceInvitation>, HostError>>;
    fn space_invitation_used_by<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<Id>, HostError>>;
    fn space_invitation_info<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpaceInvitationLookup>, HostError>>;
    fn accept_space_invitation<'a>(
        &'a self,
        token: &'a str,
        account_id: Id,
    ) -> BoxFuture<'a, Result<(HostSpaceInvitation, bool), HostError>>;
    #[allow(clippy::too_many_arguments)]
    fn register_space_account<'a>(
        &'a self,
        token: &'a str,
        email: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        session_hash: &'a [u8; 32],
        email_code: Option<&'a str>,
        require_code: bool,
    ) -> BoxFuture<'a, Result<(HostAccount, HostSession, Id), HostError>>;
    /// Creates a Local Account, Membership, and Session from one invitation.
    fn register_local_space_account<'a>(
        &'a self,
        token: &'a str,
        username: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        session_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<(HostAccount, HostSession, Id), HostError>>;
    /// Creates an open-registration Account and its initial Host Session in one transaction.
    #[allow(clippy::too_many_arguments)]
    fn create_open_account<'a>(
        &'a self,
        email: Option<&'a str>,
        username: Option<&'a str>,
        display_name: &'a str,
        password_hash: &'a str,
        space_quota: u32,
        email_verified: bool,
        session_hash: &'a [u8; 32],
        client_kind: &'a str,
        client_name: &'a str,
        email_otp: Option<(&'a str, &'a str)>,
    ) -> BoxFuture<'a, Result<(HostAccount, HostSession), HostError>>;
    /// Adds an active Account as a Member of an active Space without an invitation.
    fn add_space_member(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>>;
    /// Marks an existing Account's email address as verified.
    fn mark_email_verified(&self, account_id: Id) -> BoxFuture<'_, Result<(), HostError>>;
    fn space_by_address<'a>(
        &'a self,
        address: &'a str,
    ) -> BoxFuture<'a, Result<Option<HostSpace>, HostError>>;
    fn addresses(&self) -> BoxFuture<'_, Result<Vec<String>, HostError>>;
    fn all_spaces(&self) -> BoxFuture<'_, Result<Vec<HostSpace>, HostError>>;
    /// Returns every Space row, including deleted rows, for layout validation.
    fn all_space_rows(&self) -> BoxFuture<'_, Result<Vec<HostSpace>, HostError>>;
    fn spaces_by_status<'a>(
        &'a self,
        status: &'a str,
    ) -> BoxFuture<'a, Result<Vec<HostSpace>, HostError>>;
    fn forget_space(&self, id: Id) -> BoxFuture<'_, Result<(), HostError>>;
    fn space(&self, id: Id) -> BoxFuture<'_, Result<Option<HostSpace>, HostError>>;
    fn delete_space<'a>(
        &'a self,
        id: Id,
        owner: Id,
        expected_name: &'a str,
        now: i64,
    ) -> BoxFuture<'a, Result<HostSpace, HostError>>;
    fn restore_deleted_space(&self, id: Id) -> BoxFuture<'_, Result<HostSpace, HostError>>;
    fn release_sealed_address<'a>(
        &'a self,
        address: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    fn deleted_spaces(&self) -> BoxFuture<'_, Result<Vec<HostSpace>, HostError>>;
    fn purge_deleted_spaces(
        &self,
        before: i64,
    ) -> BoxFuture<'_, Result<Vec<(Id, String)>, HostError>>;
    fn delete_space_row(&self, id: Id) -> BoxFuture<'_, Result<(), HostError>>;
    fn insert_space<'a>(
        &'a self,
        id: Id,
        address: &'a str,
        name: &'a str,
        owner: Id,
    ) -> BoxFuture<'a, Result<HostSpace, HostError>>;
    fn reserve_space<'a>(
        &'a self,
        id: Id,
        address: &'a str,
        name: &'a str,
        owner: Id,
        quota: u32,
        deployment_max: Option<u32>,
    ) -> BoxFuture<'a, Result<HostSpace, HostError>>;
    fn session_ids(&self, account: Id) -> BoxFuture<'_, Result<Vec<Id>, HostError>>;
    fn activate_space(&self, id: Id) -> BoxFuture<'_, Result<(), HostError>>;
    fn set_space_status<'a>(
        &'a self,
        id: Id,
        status: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    fn rename_space<'a>(
        &'a self,
        id: Id,
        owner: Id,
        name: &'a str,
    ) -> BoxFuture<'a, Result<(), HostError>>;
    fn active_owned(&self, account: Id) -> BoxFuture<'_, Result<u32, HostError>>;
    fn create_handoff<'a>(
        &'a self,
        code_hash: &'a [u8; 32],
        space: Id,
        account: Id,
        host_session: Id,
        expires_at: i64,
    ) -> BoxFuture<'a, Result<(), HostError>>;
    fn consume_handoff<'a>(
        &'a self,
        code_hash: &'a [u8; 32],
        space: Id,
    ) -> BoxFuture<'a, Result<Option<Handoff>, HostError>>;
    fn issue_space_session(
        &self,
        space: Id,
        account: Id,
        host_session: Id,
    ) -> BoxFuture<'_, Result<String, HostError>>;
    fn issue_space_session_from_handoff<'a>(
        &'a self,
        space: Id,
        account: Id,
        host_session: Id,
        code_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<String, HostError>>;
    fn resolve_space_session<'a>(
        &'a self,
        space: Id,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpaceSession>, HostError>>;
    fn revoke_space_session(
        &self,
        space: Id,
        host_session: Id,
    ) -> BoxFuture<'_, Result<(), HostError>>;
    fn create_operator_token<'a>(
        &'a self,
        token_hash: &'a [u8; 32],
        expires_at: i64,
    ) -> BoxFuture<'a, Result<(), HostError>>;
    fn address_free<'a>(&'a self, address: &'a str) -> BoxFuture<'a, Result<bool, HostError>>;
    fn sealed_address<'a>(&'a self, address: &'a str) -> BoxFuture<'a, Result<bool, HostError>>;
    fn deployment_config(&self) -> BoxFuture<'_, Result<HostDeploymentConfig, HostError>>;
    fn set_deployment_config<'a>(
        &'a self,
        config: &'a HostDeploymentConfig,
    ) -> BoxFuture<'a, Result<(), HostError>>;
    fn list_host_providers(&self) -> BoxFuture<'_, Result<Vec<HostProviderRecord>, HostError>>;
    fn host_provider(&self, id: Id)
    -> BoxFuture<'_, Result<Option<HostProviderRecord>, HostError>>;
    fn insert_host_provider_with_models<'a>(
        &'a self,
        provider: &'a HostProviderRecord,
        models: &'a [HostModelRecord],
        adopt_default_model: Option<Id>,
    ) -> BoxFuture<'a, Result<Option<Id>, HostError>>;
    fn delete_host_provider(&self, id: Id) -> BoxFuture<'_, Result<bool, HostError>>;
    fn list_host_models(
        &self,
        provider_id: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<HostModelRecord>, HostError>>;
    fn host_model(&self, id: Id) -> BoxFuture<'_, Result<Option<HostModelRecord>, HostError>>;
    fn update_host_model<'a>(
        &'a self,
        model: &'a HostModelRecord,
        default_update: HostDefaultModelUpdate,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    fn space_credit(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Option<HostSpaceCreditRecord>, HostError>>;
    fn list_space_credits(&self) -> BoxFuture<'_, Result<Vec<HostSpaceCreditRecord>, HostError>>;
    fn list_space_credit_grants(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Vec<HostSpaceCreditGrant>, HostError>>;
    fn grant_space_credit<'a>(
        &'a self,
        space_id: Id,
        amount_micro_usd: u64,
        note: Option<&'a str>,
        created_by: Id,
    ) -> BoxFuture<'a, Result<HostSpaceCreditRecord, HostError>>;
    fn revoke_space_credit<'a>(
        &'a self,
        space_id: Id,
        amount_micro_usd: u64,
        note: Option<&'a str>,
        created_by: Id,
    ) -> BoxFuture<'a, Result<HostSpaceCreditRecord, HostError>>;
    fn set_space_credit_suspended(
        &self,
        space_id: Id,
        suspended: bool,
    ) -> BoxFuture<'_, Result<HostSpaceCreditRecord, HostError>>;
    fn grant_initial_credit_once(
        &self,
        account_id: Id,
        space_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>>;
    fn record_deployment_usage<'a>(
        &'a self,
        debit: &'a super::seam::UsageDebit,
    ) -> BoxFuture<'a, Result<bool, HostError>>;
    fn list_deployment_usage(
        &self,
        since_micros: Option<i64>,
        space_id: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<HostDeploymentUsageRow>, HostError>>;
    fn record_host_compute_usage<'a>(
        &'a self,
        debit: &'a super::seam::ComputeUsageDebit,
    ) -> BoxFuture<'a, Result<HostSpaceCreditRecord, HostError>>;
    fn list_host_compute_usage(
        &self,
        since_micros: Option<i64>,
        space_id: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<HostComputeUsageRow>, HostError>>;
    /// Sums billed Hosted Compute seconds per Space, optionally for one Space.
    fn list_host_compute_seconds(
        &self,
        space_id: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<(Id, u64)>, HostError>>;
}

pub(crate) trait HostBackendInternal: HostBackend + Send + Sync {
    /// Binds the Deployment key used to populate `space_members.subject` on writes.
    fn set_subject_key(&self, _key: [u8; 32]) {}

    /// Invalidates a Space's old owner before a lifecycle action.
    fn bump_space_fencing(&self, _space_id: Id) -> BoxFuture<'_, Result<u64, HostError>> {
        Box::pin(async { Ok(0) })
    }

    /// Bumps the fencing epoch and persists the Worker cleanup it requires.
    fn bump_space_fencing_with_worker_cleanup(
        &self,
        space_id: Id,
        _keep_data: bool,
    ) -> BoxFuture<'_, Result<u64, HostError>> {
        self.bump_space_fencing(space_id)
    }

    /// Takes the cross-process maintenance lease when the backend has one.
    fn try_maintenance_lock(
        &self,
    ) -> BoxFuture<'_, Result<Option<HostMaintenanceLock>, HostError>> {
        Box::pin(async { Ok(Some(HostMaintenanceLock::Local)) })
    }

    /// Serializes ownership transfers against Membership departures across Hosts.
    fn lock_space_transfer(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'_, Result<HostSpaceTransferLock, HostError>> {
        Box::pin(async { Ok(HostSpaceTransferLock::Local) })
    }

    /// Upgrades a held transfer lock into a directory lock on the same
    /// database transaction without acquiring a second pool connection.
    fn upgrade_transfer_to_directory_lock(
        &self,
        _lock: HostSpaceTransferLock,
        _space_id: Id,
    ) -> BoxFuture<'_, Result<HostSpaceDirectoryLock, HostError>> {
        Box::pin(async { Ok(HostSpaceDirectoryLock::Local) })
    }

    /// Serializes one Space's Record read and directory write across Hosts.
    fn lock_space_directory(
        &self,
        _space_id: Id,
    ) -> BoxFuture<'_, Result<HostSpaceDirectoryLock, HostError>> {
        Box::pin(async { Ok(HostSpaceDirectoryLock::Local) })
    }

    /// Writes a directory through a lock already held by its Record reader.
    fn apply_space_directory_locked<'a>(
        &'a self,
        lock: HostSpaceDirectoryLock,
        space_id: Id,
        owner: Id,
        roles: &'a [(Id, &'a str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
    ) -> BoxFuture<'a, Result<(), HostError>> {
        let _ = lock;
        self.apply_space_directory(space_id, owner, roles, operator_owner, synced_seq)
    }

    /// Reconciles one Space's directory, re-checks departure authorization
    /// against the freshly synced rows, and commits the departure atomically
    /// under the caller's held directory lock.
    #[allow(clippy::too_many_arguments)]
    fn sync_and_depart_space_member_locked<'a>(
        &'a self,
        lock: HostSpaceDirectoryLock,
        space_id: Id,
        owner: Id,
        roles: &'a [(Id, &'a str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
        caller_id: Option<Id>,
        target_id: Id,
        self_leave: bool,
    ) -> BoxFuture<'a, Result<DepartLockedOutcome, HostError>>;

    fn reset_password<'a>(
        &'a self,
        account_id: Id,
        email: &'a str,
        code: &'a str,
        password_hash: &'a str,
    ) -> BoxFuture<'a, Result<Option<SessionRevocation>, HostError>>;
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
pub(crate) enum HostSpaceTransferLock {
    /// The SQLite backend relies on the process-local transfer lock.
    Local,
    /// The PostgreSQL transaction holding the per-Space transfer advisory lock.
    #[cfg(feature = "postgres")]
    Postgres {
        /// The transaction upgraded to the directory lock on commit.
        transaction: sqlx::Transaction<'static, sqlx::Postgres>,
    },
}

/// The atomic result of syncing one Space's directory and checking/committing
/// a Membership departure under the per-Space directory lock.
#[derive(Clone, Debug)]
pub(crate) enum DepartLockedOutcome {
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
pub(crate) enum HostSpaceDirectoryLock {
    /// The SQLite backend relies on the process-local ordering lock.
    Local,
    /// The PostgreSQL transaction that owns the Space's advisory lock.
    #[cfg(feature = "postgres")]
    Postgres {
        /// The transaction released after the directory write commits.
        transaction: sqlx::Transaction<'static, sqlx::Postgres>,
    },
}

/// The deployment's accounts, sessions, and Space directory.
pub struct HostStore {
    backend: Arc<dyn HostBackendInternal>,
    schema_version: i64,
}

impl HostStore {
    /// Invalidates a Space's old owner before a lifecycle action.
    pub(crate) async fn bump_space_fencing(&self, space_id: Id) -> Result<u64, HostError> {
        self.backend.bump_space_fencing(space_id).await
    }

    /// Bumps the fencing epoch and persists the Worker cleanup it requires.
    pub(crate) async fn bump_space_fencing_with_worker_cleanup(
        &self,
        space_id: Id,
        keep_data: bool,
    ) -> Result<u64, HostError> {
        self.backend
            .bump_space_fencing_with_worker_cleanup(space_id, keep_data)
            .await
    }

    /// Takes the cross-process maintenance lease.
    pub(crate) async fn try_maintenance_lock(
        &self,
    ) -> Result<Option<HostMaintenanceLock>, HostError> {
        self.backend.try_maintenance_lock().await
    }

    /// Takes the cross-process transfer/departure serialization lock for one Space.
    pub(crate) async fn lock_space_transfer(
        &self,
        space_id: Id,
    ) -> Result<HostSpaceTransferLock, HostError> {
        self.backend.lock_space_transfer(space_id).await
    }

    /// Upgrades a held transfer lock into a directory lock on the same
    /// database transaction.
    pub(crate) async fn upgrade_transfer_to_directory_lock(
        &self,
        lock: HostSpaceTransferLock,
        space_id: Id,
    ) -> Result<HostSpaceDirectoryLock, HostError> {
        self.backend
            .upgrade_transfer_to_directory_lock(lock, space_id)
            .await
    }

    /// Takes the cross-process ordering lock for one Space directory.
    pub(crate) async fn lock_space_directory(
        &self,
        space_id: Id,
    ) -> Result<HostSpaceDirectoryLock, HostError> {
        self.backend.lock_space_directory(space_id).await
    }

    /// Binds the Deployment HMAC key so every Membership write stores `subject`.
    pub(crate) fn set_subject_key(&self, key: [u8; 32]) {
        self.backend.set_subject_key(key);
    }

    /// Replaces one Space directory while its Record-read lock is held.
    pub(crate) async fn apply_space_directory_locked(
        &self,
        lock: HostSpaceDirectoryLock,
        space_id: Id,
        owner: Id,
        roles: &[(Id, &str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
    ) -> Result<(), HostError> {
        self.backend
            .apply_space_directory_locked(lock, space_id, owner, roles, operator_owner, synced_seq)
            .await
    }

    /// Reconciles one Space directory, re-checks departure authorization, and
    /// commits the departure atomically under the held directory lock.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn sync_and_depart_space_member_locked(
        &self,
        lock: HostSpaceDirectoryLock,
        space_id: Id,
        owner: Id,
        roles: &[(Id, &str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
        caller_id: Option<Id>,
        target_id: Id,
        self_leave: bool,
    ) -> Result<DepartLockedOutcome, HostError> {
        self.backend
            .sync_and_depart_space_member_locked(
                lock,
                space_id,
                owner,
                roles,
                operator_owner,
                synced_seq,
                caller_id,
                target_id,
                self_leave,
            )
            .await
    }

    /// Opens the deployment tables in the process-wide PostgreSQL pool.
    #[cfg(feature = "postgres")]
    #[cfg(test)]
    pub(crate) async fn open_postgres(pool: sqlx::PgPool) -> Result<Self, HostError> {
        let backend = postgres::PostgresHostStore::open_postgres(pool).await?;
        let schema_version = backend.schema_version().await?;
        Ok(Self::from_backend_at(Arc::new(backend), schema_version))
    }

    /// Opens the deployment tables with an isolated control pool.
    #[cfg(feature = "postgres")]
    pub(crate) async fn open_postgres_with_control(
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
    ) -> Result<Self, HostError> {
        let backend =
            postgres::PostgresHostStore::open_postgres_with_control(pool, control_pool).await?;
        let schema_version = backend.schema_version().await?;
        Ok(Self::from_backend_at(Arc::new(backend), schema_version))
    }

    /// Opens the deployment database under `root/host`.
    pub async fn open(root: &Path) -> Result<Self, HostError> {
        Ok(Self::from_backend(Arc::new(
            sqlite::SqliteHostStore::open(root).await?,
        )))
    }

    /// Opens the deployment database under `root/host` without creating it or
    /// running migrations, for an offline recovery command.
    ///
    /// The Host must be stopped: accepting an older physical schema never
    /// upgrades it, and refusing a newer one keeps a recovery from writing a
    /// database this build does not understand.
    pub async fn open_offline(root: &Path) -> Result<Self, HostError> {
        sqlite::SqliteHostStore::open_offline(root).await
    }

    /// Opens a PostgreSQL deployment by URL for an offline recovery command.
    #[cfg(feature = "postgres")]
    pub async fn open_postgres_url(url: &str) -> Result<Self, HostError> {
        let pool = crate::postgres::build_pool(url, None)
            .await
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        let control = crate::postgres::control_pool_from(&pool)
            .await
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        let backend =
            postgres::PostgresHostStore::open_postgres_with_control(pool, control).await?;
        let schema_version = backend.schema_version().await?;
        Ok(Self::from_backend_at(Arc::new(backend), schema_version))
    }

    /// Returns the Account one email or username names.
    pub(crate) async fn account_by_identifier(
        &self,
        identifier: &str,
    ) -> Result<Option<HostAccount>, HostError> {
        let identifier = identifier.trim();
        if identifier.contains('@') {
            Ok(self
                .backend
                .account_by_email(identifier)
                .await?
                .map(|(account, _)| account))
        } else {
            Ok(self
                .backend
                .account_by_username(identifier)
                .await?
                .map(|(account, _)| account))
        }
    }

    /// Replaces an Account's password and clears its credentials offline.
    pub(crate) async fn recover_password_offline(
        &self,
        account: Id,
        password_hash: &str,
    ) -> Result<Option<OfflineRecovery>, HostError> {
        self.backend
            .recover_password_offline(account, password_hash)
            .await
    }

    /// Removes an Account's Authenticator and clears its credentials offline.
    pub(crate) async fn recover_authenticator_offline(
        &self,
        account: Id,
    ) -> Result<Option<OfflineRecovery>, HostError> {
        self.backend.recover_authenticator_offline(account).await
    }

    /// Wraps an already opened backend.
    pub(crate) fn from_backend(backend: Arc<dyn HostBackendInternal>) -> Self {
        Self::from_backend_at(backend, SCHEMA_VERSION)
    }

    /// Wraps an opened backend with its physical schema version.
    fn from_backend_at(backend: Arc<dyn HostBackendInternal>, schema_version: i64) -> Self {
        Self {
            backend,
            schema_version,
        }
    }

    /// Returns the physical Host schema version observed at startup.
    #[must_use]
    pub(crate) fn schema_version(&self) -> i64 {
        self.schema_version
    }

    /// Changes a password and revokes Sessions in one transaction.
    pub(crate) async fn reset_password(
        &self,
        account_id: Id,
        email: &str,
        code: &str,
        password_hash: &str,
    ) -> Result<Option<SessionRevocation>, HostError> {
        self.backend
            .reset_password(account_id, email, code, password_hash)
            .await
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
        if display_name.is_empty() || display_name.chars().count() > 64 {
            return Err(HostError::InvalidDisplayName);
        }
        Ok(())
    }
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

impl Deref for HostStore {
    type Target = dyn HostBackend;

    fn deref(&self) -> &Self::Target {
        self.backend.as_ref()
    }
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
