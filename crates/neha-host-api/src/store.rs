//! Wire shapes for Control Plane persisted entities exposed on `/api/host/*`.

use neha::id::Id;
use neha::seq::Seq;
use neha::surface::StoredWebSearchConfig;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::RegistrationMode;

/// Default Catalog Credit scale (`1,000 credits` per `$1` of Catalog reference pricing).
const fn default_catalog_credits_per_usd() -> u64 {
    neha::usage::DEFAULT_CATALOG_CREDITS_PER_USD
}

/// Global Deployment web-search, hosted-Model billing, and admission configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostDeploymentConfig {
    /// Global emergency pause for all Deployment hosted Models.
    pub managed_models_paused: bool,
    /// Hourly rate for worker-backed Hosted Computers in micro-USD (`0` = Free).
    #[serde(default)]
    pub hosted_compute_rate_micro_usd_per_hour: u64,
    /// Whether an Operator has explicitly configured the hourly rate.
    ///
    /// While false, `NEHA_HOSTED_COMPUTE_RATE_CREDITS_PER_HOUR` (or
    /// `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR`) supplies the default rate; an
    /// explicit `0` is Free and never overridden.
    #[serde(default)]
    pub hosted_compute_rate_configured: bool,
    /// Global emergency pause for new Hosted Compute sessions.
    #[serde(default)]
    pub hosted_compute_paused: bool,
    /// Automatic one-time initial credit per Account's first Space, in micro-USD.
    pub default_initial_credit_micro_usd: u64,
    /// Effective Credits per `$1` of built-in USD Catalog reference price.
    ///
    /// Used when importing, previewing, or refreshing Catalog Models and for
    /// USD fallback rates. Defaults to `1,000` (`$1 = 1,000 credits`); for
    /// RMB-oriented deployments (`¥1 ≈ 100` Credits), Operators commonly set
    /// `720`.
    #[serde(default = "default_catalog_credits_per_usd")]
    pub catalog_credits_per_usd: u64,
    /// Whether an Operator has explicitly persisted `catalog_credits_per_usd`.
    ///
    /// While false, `NEHA_CATALOG_CREDITS_PER_USD` supplies the default, falling
    /// back to `1,000`.
    #[serde(default)]
    pub catalog_credits_per_usd_configured: bool,
    /// Operator's recommended default Deployment Model, if set.
    pub default_model_id: Option<Id>,
    /// Operator override for who may self-register (`None` follows environment default).
    pub registration_mode: Option<RegistrationMode>,
    /// Operator override for the Space quota granted to self-registered Accounts.
    pub default_space_quota: Option<u32>,
    /// Deployment web-search configuration. The sealed API key is deliberately
    /// absent from this public wire shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub web_search: Option<StoredWebSearchConfig>,
    /// Last update timestamp in Unix microseconds.
    pub updated_at: i64,
}

impl Default for HostDeploymentConfig {
    fn default() -> Self {
        Self {
            managed_models_paused: false,
            hosted_compute_rate_micro_usd_per_hour: 0,
            hosted_compute_rate_configured: false,
            hosted_compute_paused: false,
            default_initial_credit_micro_usd: 0,
            catalog_credits_per_usd: neha::usage::DEFAULT_CATALOG_CREDITS_PER_USD,
            catalog_credits_per_usd_configured: false,
            default_model_id: None,
            registration_mode: None,
            default_space_quota: None,
            web_search: None,
            updated_at: 0,
        }
    }
}

impl HostDeploymentConfig {
    /// Returns the configuration the authoritative write path persists.
    ///
    /// Unconfigured environment-derived rates only ever enter memory on read;
    /// persisting them would freeze the current environment value as if the
    /// Operator chose it. Both the SQLite and PostgreSQL `set_deployment_config`
    /// implementations normalize here so admission-setting and billing writes
    /// share one rule.
    #[must_use]
    pub fn normalized_for_persistence(mut self) -> Self {
        if !self.hosted_compute_rate_configured {
            self.hosted_compute_rate_micro_usd_per_hour = 0;
        }
        if !self.catalog_credits_per_usd_configured {
            self.catalog_credits_per_usd = neha::usage::DEFAULT_CATALOG_CREDITS_PER_USD;
        }
        self
    }
}

/// One immutable audit entry in `host_account_credit_grants`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostAccountCreditGrant {
    pub id: Id,
    pub account_id: Id,
    pub kind: String,
    pub amount_micro_usd: i64,
    pub note: Option<String>,
    pub created_by: Option<Id>,
    pub created_at: i64,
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

/// One external identity linked to an Account.
///
/// `(provider_id, subject)` is the pair the identity provider keeps stable, so
/// an Account stays the same Account when the User changes their address there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostIdentity {
    /// The link's identifier.
    pub id: Id,
    /// The Account it signs in.
    pub account_id: Id,
    /// The configured provider this identity belongs to.
    pub provider_id: String,
    /// The provider's stable subject for this User.
    pub subject: String,
    /// The address the provider reported when the link was last used.
    pub email: Option<String>,
    /// When the link was made.
    pub created_at: i64,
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

/// The lifecycle state of one Space in the deployment directory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "snake_case")]
pub enum SpaceStatus {
    /// Reserved, with its home not yet published.
    Creating,
    /// Serving Members and available to the directory.
    #[default]
    Active,
    /// Frozen: readable but not open for new work.
    Disabled,
    /// Logically deleted and retained for restore or purge.
    Deleted,
}

impl SpaceStatus {
    /// Returns the stored and wire spelling of this status.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Creating => "creating",
            Self::Active => "active",
            Self::Disabled => "disabled",
            Self::Deleted => "deleted",
        }
    }

    /// Parses one stored or wire status spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "creating" => Some(Self::Creating),
            "active" => Some(Self::Active),
            "disabled" => Some(Self::Disabled),
            "deleted" => Some(Self::Deleted),
            _ => None,
        }
    }

    /// Returns whether a Space in this state can be administratively changed.
    #[must_use]
    pub const fn is_administrable(self) -> bool {
        matches!(self, Self::Active | Self::Disabled)
    }
}

impl std::fmt::Display for SpaceStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for SpaceStatus {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown Space status `{value}`"))
    }
}

/// One Space in the deployment directory.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostSpace {
    /// The immutable identifier.
    pub id: Id,
    /// The subdomain prefix.
    pub address: String,
    /// Optional Operator-configured custom HTTPS hostname that replaces
    /// `{address}.{NEHA_DOMAIN}` as this Space's sole canonical host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub custom_host: Option<String>,
    /// The name a person reads.
    pub name: String,
    /// The account that owns it.
    pub owner_account_id: Id,
    /// The Space's lifecycle state.
    pub status: SpaceStatus,
    /// When it was made.
    pub created_at: i64,
    /// When it was deleted, or `None` while it is available.
    pub deleted_at: Option<i64>,
    /// Certified Space Record roster sequence last reconciled into this Host row.
    #[serde(default, skip_serializing)]
    #[ts(skip)]
    pub directory_synced_seq: Option<Seq>,
    /// The compute pool that serves this Space.
    ///
    /// Internal scheduling state: it is absent from every public response and
    /// generated wire type. A value saved before the field existed, or decoded
    /// from JSON that omits it, reads as the default pool.
    #[serde(default = "default_compute_pool", skip_serializing)]
    #[ts(skip)]
    pub compute_pool: String,
}

pub use neha::compute_pool::{
    COMPUTE_POOL_MAX_LEN, DEFAULT_COMPUTE_POOL, default_compute_pool, valid_compute_pool,
};

/// Whether a Space invitation is a reusable link or addresses one recipient.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "snake_case")]
pub enum SpaceInvitationKind {
    /// A reusable link anyone holding its token may open.
    #[default]
    Link,
    /// An invitation addressed to one named Account.
    Direct,
}

/// One invitation to join a Space, without its token.
#[derive(Clone, Debug, Serialize, Deserialize)]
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
    /// The normalized email or username a direct invitation addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    /// When the recipient declined it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_at: Option<i64>,
    /// Whether it is a reusable link or a direct invitation.
    #[serde(default)]
    pub kind: SpaceInvitationKind,
    /// The kind of container a link invitation lands its recipient in
    /// (`board` or `group`), when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing_kind: Option<String>,
    /// The container a link invitation lands its recipient in, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing_id: Option<Id>,
}

/// The lifecycle of one Space invitation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceInvitationStatus {
    /// Unused, unrevoked, unexpired, and not declined.
    Pending,
    /// Consumed by an Account.
    Used,
    /// Its lifetime ended before consumption.
    Expired,
    /// Withdrawn by the Space Owner.
    Revoked,
    /// Declined by its named recipient.
    Declined,
}

/// The Owner-facing metadata of one Space invitation, without its token.
#[derive(Clone, Debug, Serialize, Deserialize)]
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
    /// The normalized email or username a direct invitation addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<String>,
    /// When the recipient declined it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declined_at: Option<i64>,
    /// Whether it is a reusable link or a direct invitation.
    #[serde(default)]
    pub kind: SpaceInvitationKind,
    /// The kind of container a link invitation lands its recipient in
    /// (`board` or `group`), when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing_kind: Option<String>,
    /// The container a link invitation lands its recipient in, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing_id: Option<Id>,
}

impl HostSpaceInvitation {
    /// Returns whether this invitation has reached its use cap.
    ///
    /// A direct invitation admits exactly one Account, so it is exhausted as
    /// soon as that Account consumed it; a link keeps its finite or unlimited
    /// use count.
    #[must_use]
    pub fn is_exhausted(&self) -> bool {
        if self.kind == SpaceInvitationKind::Direct {
            return self.used_at.is_some();
        }
        self.used_at.is_some() || (self.max_uses > 0 && self.use_count >= self.max_uses)
    }

    /// Returns this invitation's lifecycle status at `now` (Unix microseconds).
    #[must_use]
    pub fn status(&self, now: i64) -> SpaceInvitationStatus {
        if self.revoked_at.is_some() {
            SpaceInvitationStatus::Revoked
        } else if self.declined_at.is_some() {
            SpaceInvitationStatus::Declined
        } else if self.is_exhausted() {
            SpaceInvitationStatus::Used
        } else if self.expires_at <= now {
            SpaceInvitationStatus::Expired
        } else {
            SpaceInvitationStatus::Pending
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{COMPUTE_POOL_MAX_LEN, DEFAULT_COMPUTE_POOL, valid_compute_pool};

    #[test]
    fn the_control_plane_pool_helpers_delegate_to_the_canonical_contract() {
        let cases = [
            "", "default", "a", "0", "pool-a", "a-", "a--b", "A", "a_b", "-a", "a b", "é", "\0",
            "a\u{7f}",
        ];
        for value in cases {
            assert_eq!(
                valid_compute_pool(value),
                neha::compute_pool::valid_compute_pool(value),
                "{value:?}"
            );
        }
        let boundary = "a".repeat(COMPUTE_POOL_MAX_LEN);
        assert_eq!(
            valid_compute_pool(&boundary),
            neha::compute_pool::valid_compute_pool(&boundary)
        );
        assert!(!valid_compute_pool(&format!("{boundary}a")));
        assert_eq!(
            DEFAULT_COMPUTE_POOL,
            neha::compute_pool::DEFAULT_COMPUTE_POOL
        );
        assert_eq!(
            COMPUTE_POOL_MAX_LEN,
            neha::compute_pool::COMPUTE_POOL_MAX_LEN
        );
    }
}
