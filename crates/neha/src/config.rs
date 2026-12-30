//! Configuration vocabulary shared by deployment and Space startup.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::deployment::DeploymentMode;
use crate::id::Id;

mod plugin_catalog;
pub use plugin_catalog::*;

/// Where the bytes of Files are stored.
#[derive(Clone, Debug, Default)]
pub enum Storage {
    /// A directory under the Space home.
    #[default]
    Local,
    /// A prefix of an S3-compatible bucket.
    S3(S3Storage),
}

impl Storage {
    /// Scopes an S3 store to one Space; a local store stays local.
    #[must_use]
    pub fn for_space(&self, space_id: Id) -> Storage {
        match self {
            Self::Local => Self::Local,
            Self::S3(storage) => Self::S3(storage.for_space(space_id)),
        }
    }
}

/// How Auto review judges an action that would otherwise ask.
///
/// Auto review resolves a review Model from the Space's choice, this
/// `review_model`, the Space or Deployment default Model, or the acting User's
/// own Personal Model, in that order. The timeout bounds one review call, so a
/// slow reviewer falls back to asking instead of stalling the Run.
#[derive(Clone, Debug)]
pub struct ApprovalsConfig {
    /// The Model Auto review calls when the Space has no explicit choice.
    pub review_model: Option<String>,
    /// How long one review call may take.
    pub review_timeout: Duration,
}

impl Default for ApprovalsConfig {
    fn default() -> Self {
        Self {
            review_model: None,
            review_timeout: Duration::from_secs(10),
        }
    }
}

/// The built-in defaults for the three user-adjustable Space concurrency
/// limits.
pub const DEFAULT_MAX_CONCURRENT_RUNS_PER_BOT: u32 = 3;
/// The built-in default for how many Subagents one Bot runs at once.
pub const DEFAULT_MAX_CONCURRENT_SUBAGENTS: u32 = 4;
/// The built-in default for how many Automations one Space runs at once.
pub const DEFAULT_AUTOMATIONS_CONCURRENT: u32 = 3;

/// The legal hard range for `max_concurrent_runs_per_bot`.
pub const MAX_CONCURRENT_RUNS_PER_BOT_RANGE: std::ops::RangeInclusive<u32> = 1..=64;
/// The legal hard range for `max_concurrent_subagents`.
pub const MAX_CONCURRENT_SUBAGENTS_RANGE: std::ops::RangeInclusive<u32> = 1..=64;
/// The legal hard range for `automations_concurrent`.
pub const AUTOMATIONS_CONCURRENT_RANGE: std::ops::RangeInclusive<u32> = 1..=100;

/// The hard upper bounds used when no Operator ceiling is configured.
pub const MAX_CONCURRENT_RUNS_PER_BOT_HARD_MAX: u32 = 64;
/// The hard upper bound for `max_concurrent_subagents` when no ceiling is set.
pub const MAX_CONCURRENT_SUBAGENTS_HARD_MAX: u32 = 64;
/// The hard upper bound for `automations_concurrent` when no ceiling is set.
pub const AUTOMATIONS_CONCURRENT_HARD_MAX: u32 = 100;

/// A Space's stored concurrency overrides.
///
/// Each field is `None` when the Space inherits the configured baseline for
/// that limit. An empty override clears every Space-level custom value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpaceLimitsOverride {
    /// How many Main-lane Runs one Bot may execute concurrently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_runs_per_bot: Option<u32>,
    /// How many Subagents one Bot may run at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_subagents: Option<u32>,
    /// How many Automation runs one Space may run at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automations_concurrent: Option<u32>,
}

impl SpaceLimitsOverride {
    /// Returns whether this override sets no field.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.max_concurrent_runs_per_bot.is_none()
            && self.max_concurrent_subagents.is_none()
            && self.automations_concurrent.is_none()
    }

    /// Returns whether every set field fits its hard range.
    #[must_use]
    pub fn is_in_range(&self) -> bool {
        self.max_concurrent_runs_per_bot
            .is_none_or(|value| MAX_CONCURRENT_RUNS_PER_BOT_RANGE.contains(&value))
            && self
                .max_concurrent_subagents
                .is_none_or(|value| MAX_CONCURRENT_SUBAGENTS_RANGE.contains(&value))
            && self
                .automations_concurrent
                .is_none_or(|value| AUTOMATIONS_CONCURRENT_RANGE.contains(&value))
    }
}

/// The optional Operator ceilings for the user-adjustable concurrency limits.
///
/// A `None` field leaves that limit bounded only by its hard maximum. A
/// configured ceiling clamps both the effective value and the values a Space
/// Owner or Admin may write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpaceLimitCeilings {
    /// The Operator ceiling for `max_concurrent_runs_per_bot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_runs_per_bot: Option<u32>,
    /// The Operator ceiling for `max_concurrent_subagents`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_subagents: Option<u32>,
    /// The Operator ceiling for `automations_concurrent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automations_concurrent: Option<u32>,
}

impl SpaceLimitCeilings {
    /// Returns whether no Operator ceiling is configured.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.max_concurrent_runs_per_bot.is_none()
            && self.max_concurrent_subagents.is_none()
            && self.automations_concurrent.is_none()
    }

    /// Returns the effective ceiling for each limit, falling back to the hard
    /// maximum and never exceeding it.
    #[must_use]
    pub fn effective(&self) -> ResolvedConcurrencyLimits {
        ResolvedConcurrencyLimits {
            max_concurrent_runs_per_bot: self
                .max_concurrent_runs_per_bot
                .unwrap_or(MAX_CONCURRENT_RUNS_PER_BOT_HARD_MAX)
                .min(MAX_CONCURRENT_RUNS_PER_BOT_HARD_MAX),
            max_concurrent_subagents: self
                .max_concurrent_subagents
                .unwrap_or(MAX_CONCURRENT_SUBAGENTS_HARD_MAX)
                .min(MAX_CONCURRENT_SUBAGENTS_HARD_MAX),
            automations_concurrent: self
                .automations_concurrent
                .unwrap_or(AUTOMATIONS_CONCURRENT_HARD_MAX)
                .min(AUTOMATIONS_CONCURRENT_HARD_MAX),
        }
    }
}

/// The effective values of the three user-adjustable concurrency limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedConcurrencyLimits {
    /// Effective `max_concurrent_runs_per_bot`.
    pub max_concurrent_runs_per_bot: u32,
    /// Effective `max_concurrent_subagents`.
    pub max_concurrent_subagents: u32,
    /// Effective `automations_concurrent`.
    pub automations_concurrent: u32,
}

/// Limits for unattended work and for each Run.
#[derive(Clone, Copy, Debug)]
pub struct LimitsConfig {
    /// The maximum number of distinct File bytes this Space may retain.
    ///
    /// `None` (or a configured zero) leaves File storage unlimited. A finite
    /// limit must be at least [`crate::file::MAX_FILE_BYTES`].
    pub max_space_file_bytes: Option<u64>,
    /// How long an unattended Approval, credential request, or Question waits.
    pub unattended_expiry: Duration,
    /// The global wall-clock budget of one Run; Automation uses the stricter
    /// of this and its own limit.
    pub run_wall_clock: Duration,
    /// The global Action budget of one Run; Automation uses the stricter of
    /// this and its own limit.
    pub run_max_actions: u32,
    /// How many Automations one Bot may hold.
    pub automations_per_bot: u32,
    /// How many Automation runs one Space may run at once.
    pub automations_concurrent: u32,
    /// How many Automation firings one Space may record per hour.
    pub automations_per_hour: u32,
    /// The Automation wall-clock budget, capped by the global Run budget.
    pub automation_wall_clock: Duration,
    /// The Automation Action budget, capped by the global Run budget.
    pub automation_max_actions: u32,
    /// How many consecutive failed normal runs pause Automation.
    pub automation_auto_pause_failures: u32,
    /// How many automatic Thread handoffs may follow one human Message.
    pub max_thread_handoffs: u32,
    /// How many Main-lane Runs one Bot may execute concurrently across
    /// distinct Chats, Groups, and Boards.
    pub max_concurrent_runs_per_bot: u32,
    /// How many Subagents one Bot may run at once.
    pub max_concurrent_subagents: u32,
    /// How deep Subagents may nest.
    pub max_subagent_depth: u32,
    /// How many finished Subagents may wake their parent without a new User
    /// Message.
    pub max_subagent_deliveries: u32,
    /// The Subagent wall-clock budget, capped by the global Run budget.
    ///
    /// A Subagent Run derived from an Automation is additionally capped by
    /// `automation_wall_clock`.
    pub subagent_wall_clock: Duration,
    /// The Subagent Action budget, capped by the global Run budget.
    ///
    /// A Subagent Run derived from an Automation is additionally capped by
    /// `automation_max_actions`.
    pub subagent_max_actions: u32,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_space_file_bytes: None,
            unattended_expiry: Duration::from_secs(30 * 60),
            run_wall_clock: Duration::from_secs(24 * 60 * 60),
            run_max_actions: 2_000,
            automations_per_bot: 50,
            automations_concurrent: DEFAULT_AUTOMATIONS_CONCURRENT,
            automations_per_hour: 60,
            automation_wall_clock: Duration::from_secs(60 * 60),
            automation_max_actions: 200,
            automation_auto_pause_failures: 5,
            max_thread_handoffs: 8,
            max_concurrent_runs_per_bot: DEFAULT_MAX_CONCURRENT_RUNS_PER_BOT,
            max_concurrent_subagents: DEFAULT_MAX_CONCURRENT_SUBAGENTS,
            max_subagent_depth: 1,
            max_subagent_deliveries: 8,
            subagent_wall_clock: Duration::from_secs(24 * 60 * 60),
            subagent_max_actions: 1_000,
        }
    }
}

impl LimitsConfig {
    /// Resolves the effective concurrency limits from a Space override and the
    /// optional Operator ceilings.
    ///
    /// This is the single authority for the three hot-reloadable limits:
    /// `min(space_override.unwrap_or(baseline), ceiling.unwrap_or(hard_max))`.
    #[must_use]
    pub fn resolve_concurrency(
        &self,
        space_override: Option<&SpaceLimitsOverride>,
        ceilings: &SpaceLimitCeilings,
    ) -> ResolvedConcurrencyLimits {
        let ceilings = ceilings.effective();
        let resolve = |baseline: u32, stored: Option<u32>, ceiling: u32| {
            let raw = stored.unwrap_or(baseline);
            raw.min(ceiling)
        };
        ResolvedConcurrencyLimits {
            max_concurrent_runs_per_bot: resolve(
                self.max_concurrent_runs_per_bot,
                space_override.and_then(|limits| limits.max_concurrent_runs_per_bot),
                ceilings.max_concurrent_runs_per_bot,
            ),
            max_concurrent_subagents: resolve(
                self.max_concurrent_subagents,
                space_override.and_then(|limits| limits.max_concurrent_subagents),
                ceilings.max_concurrent_subagents,
            ),
            automations_concurrent: resolve(
                self.automations_concurrent,
                space_override.and_then(|limits| limits.automations_concurrent),
                ceilings.automations_concurrent,
            ),
        }
    }

    /// Returns a copy with the three resolved concurrency limits applied.
    #[must_use]
    pub fn with_resolved_concurrency(self, resolved: ResolvedConcurrencyLimits) -> Self {
        Self {
            max_concurrent_runs_per_bot: resolved.max_concurrent_runs_per_bot,
            max_concurrent_subagents: resolved.max_concurrent_subagents,
            automations_concurrent: resolved.automations_concurrent,
            ..self
        }
    }
}

/// What an S3-compatible store needs.
#[derive(Clone, Debug)]
pub struct S3Storage {
    /// The bucket that holds this Space's objects.
    pub bucket: String,
    /// The bucket's region; every S3 service names one, even outside AWS.
    pub region: String,
    /// The key prefix that belongs to this Space, without edge slashes.
    pub prefix: String,
    /// The service endpoint the bucket lives at.
    pub endpoint: String,
    /// The credential profile to read; absent means the default chain.
    pub profile: Option<String>,
    /// Whether requests use bucket-as-host addressing.
    pub virtual_host: bool,
    /// A KMS key for server-side encryption; absent means no SSE-KMS.
    pub sse_kms_key_id: Option<String>,
}

impl S3Storage {
    /// Derives the store scoped to one Space under `spaces/<space_id>`.
    #[must_use]
    pub fn for_space(&self, space_id: Id) -> S3Storage {
        let space_prefix = format!("spaces/{space_id}");
        let prefix = if self.prefix.is_empty() {
            space_prefix
        } else {
            format!("{}/{}", self.prefix, space_prefix)
        };

        Self {
            prefix,
            ..self.clone()
        }
    }
}

impl fmt::Display for Storage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => formatter.write_str("a directory in this Space"),
            Self::S3(storage) => {
                write!(formatter, "s3://{}", storage.bucket)?;
                if !storage.prefix.is_empty() {
                    write!(formatter, "/{}", storage.prefix)?;
                }
                write!(formatter, " at {}", storage.endpoint)
            }
        }
    }
}

/// The configuration cannot be read.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// The file exists but cannot be read.
    #[error("cannot read the configuration at {}: {source}", path.display())]
    Read {
        /// The file that cannot be read.
        path: PathBuf,
        /// Why it cannot be read.
        #[source]
        source: std::io::Error,
    },
    /// The file is not the TOML this build knows.
    #[error(
        "cannot parse the configuration at {}, line {line}, column {column}: {message}",
        path.display()
    )]
    Parse {
        /// The file that cannot be parsed.
        path: PathBuf,
        /// The 1-based line the failure points at.
        line: usize,
        /// The 1-based column the failure points at.
        column: usize,
        /// What went wrong, without the offending line's text.
        message: String,
    },
    /// A value is not valid for the store it names.
    #[error("the configuration is invalid: {0}")]
    Invalid(String),
}

fn database_utf8_env(
    lookup: &mut impl FnMut(&str) -> Option<std::ffi::OsString>,
    name: &str,
) -> Result<Option<String>, ConfigError> {
    let Some(value) = lookup(name) else {
        return Ok(None);
    };
    value
        .into_string()
        .map(Some)
        .map_err(|_| ConfigError::Invalid(format!("{name} is not UTF-8")))
}

/// The database backend and PostgreSQL pool parameters resolved once at startup.
#[derive(Clone, PartialEq, Eq)]
pub enum DatabasePlan {
    /// Local per-Space SQLite databases.
    Sqlite,
    /// Shared PostgreSQL pools.
    Postgres {
        /// The runtime PostgreSQL connection URL (`NEHA_DATABASE_URL`).
        url: String,
        /// The optional owner-role PostgreSQL URL for schema setup (`NEHA_PG_INIT_DATABASE_URL`).
        init_url: Option<String>,
        /// Optional pool size override (`NEHA_PG_MAX_CONNECTIONS`, at least 2).
        max_connections: Option<u32>,
        /// Optional prepared-statement cache capacity (`NEHA_PG_STATEMENT_CACHE`).
        statement_cache: Option<usize>,
    },
}

impl fmt::Debug for DatabasePlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Database URLs carry role passwords; redact them from logs and panic output.
        match self {
            Self::Sqlite => formatter.write_str("DatabasePlan::Sqlite"),
            Self::Postgres {
                init_url,
                max_connections,
                statement_cache,
                ..
            } => formatter
                .debug_struct("DatabasePlan::Postgres")
                .field("url", &"<redacted>")
                .field("init_url", &init_url.as_ref().map(|_| "<redacted>"))
                .field("max_connections", max_connections)
                .field("statement_cache", statement_cache)
                .finish(),
        }
    }
}

impl DatabasePlan {
    /// Returns whether this plan selects PostgreSQL.
    #[must_use]
    pub fn is_postgres(&self) -> bool {
        matches!(self, Self::Postgres { .. })
    }

    /// Parses and validates database environment variables through a
    /// caller-supplied lookup.
    pub fn from_env_lookup(
        deployment: DeploymentMode,
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ConfigError> {
        let database = database_utf8_env(&mut lookup, "NEHA_DATABASE_URL")?;
        let url = match database.as_deref().map(str::trim) {
            None => {
                if deployment.requires_postgres() {
                    return Err(ConfigError::Invalid(format!(
                        "a {} deployment requires NEHA_DATABASE_URL to name PostgreSQL; SQLite is only for Local mode",
                        deployment.label()
                    )));
                }
                return Ok(Self::Sqlite);
            }
            Some(value) if value.is_empty() || value.starts_with("sqlite:") => {
                if deployment.requires_postgres() {
                    return Err(ConfigError::Invalid(format!(
                        "a {} deployment requires PostgreSQL, not SQLite; SQLite is only for Local mode",
                        deployment.label()
                    )));
                }
                return Ok(Self::Sqlite);
            }
            Some(value) => {
                if deployment == DeploymentMode::Local {
                    return Err(ConfigError::Invalid(
                        "a Local deployment uses SQLite; PostgreSQL is for Standalone or Cluster"
                            .to_owned(),
                    ));
                }
                if !(value.starts_with("postgres://") || value.starts_with("postgresql://")) {
                    return Err(ConfigError::Invalid(
                        "NEHA_DATABASE_URL must be a postgres:// or postgresql:// URL".to_owned(),
                    ));
                }
                value.to_owned()
            }
        };

        let max_connections = match database_utf8_env(&mut lookup, "NEHA_PG_MAX_CONNECTIONS")? {
            Some(value) => {
                let max = value.trim().parse::<u32>().map_err(|_| {
                    ConfigError::Invalid(
                        "NEHA_PG_MAX_CONNECTIONS must be a positive integer".to_owned(),
                    )
                })?;
                if max < 2 {
                    return Err(ConfigError::Invalid(
                        "NEHA_PG_MAX_CONNECTIONS must be at least 2".to_owned(),
                    ));
                }
                Some(max)
            }
            None => None,
        };

        let init_url = match database_utf8_env(&mut lookup, "NEHA_PG_INIT_DATABASE_URL")? {
            Some(value) => {
                let value = value.trim();
                if value.is_empty() {
                    None
                } else if !(value.starts_with("postgres://") || value.starts_with("postgresql://"))
                {
                    return Err(ConfigError::Invalid(
                        "NEHA_PG_INIT_DATABASE_URL must be a postgres:// or postgresql:// URL"
                            .to_owned(),
                    ));
                } else {
                    Some(value.to_owned())
                }
            }
            None => None,
        };

        let statement_cache = match database_utf8_env(&mut lookup, "NEHA_PG_STATEMENT_CACHE")? {
            Some(value) => {
                let capacity = value.trim().parse::<usize>().map_err(|_| {
                    ConfigError::Invalid(
                        "NEHA_PG_STATEMENT_CACHE must be a non-negative integer".to_owned(),
                    )
                })?;
                Some(capacity)
            }
            None => None,
        };

        Ok(Self::Postgres {
            url,
            init_url,
            max_connections,
            statement_cache,
        })
    }
}

/// The address one deployment gives its only Space when it hosts one.
pub const DEFAULT_SPACE_ADDRESS: &str = "default";

/// The sign-in methods one deployment offers, from `[auth]`.
///
/// External sign-in belongs to a Hosted deployment: a Local deployment keeps
/// its local account and refuses the section. A provider's `client_secret` is
/// read from the environment variable it names at load time, so the file never
/// holds the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthConfig {
    /// Whether the deployment accepts a password sign-in.
    pub password_login: bool,
    /// Optional Hosted override for whether Accounts require an email address
    /// (`[auth] require_email` / `NEHA_AUTH_REQUIRE_EMAIL`). `None` keeps the
    /// topology default (`false` on Local, `true` on Hosted).
    pub require_email: Option<bool>,
    /// Whether automatic initial Deployment credits apply only to Operator and
    /// Account-invited Accounts (`[auth] initial_credit_invited_only` /
    /// `NEHA_INITIAL_CREDIT_INVITED_ONLY`), leaving openly registered Accounts
    /// with no automatic free credit.
    pub initial_credit_invited_only: bool,
    /// The external providers, in the order the sign-in page shows them.
    pub providers: Vec<ExternalProvider>,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            password_login: true,
            require_email: None,
            initial_credit_invited_only: false,
            providers: Vec::new(),
        }
    }
}

/// The authorization protocol an external provider speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExternalProviderKind {
    /// Google's OpenID Connect endpoints.
    Google,
    /// GitHub's OAuth 2.0 endpoints.
    GitHub,
    /// Microsoft Entra ID.
    Microsoft,
    /// Any standard OpenID Connect provider.
    Oidc,
}

/// The tenant form one Microsoft Entra ID provider signs in against.
///
/// A tenant is either a multi-tenant sentinel or one tenant's GUID, never a
/// domain name: Entra ID writes the tenant GUID into `iss` and `tid` whatever
/// the portal shows, so the configuration parses to this mode and every token
/// rule reads the mode instead of re-testing the string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicrosoftTenantMode {
    /// One tenant, named by its GUID: every token names exactly that tenant.
    Single,
    /// The `common` sentinel: work, school, and personal accounts.
    Common,
    /// The `organizations` sentinel: work and school accounts only.
    Organizations,
    /// The `consumers` sentinel: personal accounts only.
    Consumers,
}

/// Whether one text is the canonical GUID form Microsoft uses for a tenant: 36
/// characters in the `8-4-4-4-12` hexadecimal shape, in either case.
#[must_use]
pub fn is_tenant_id(tenant: &str) -> bool {
    let bytes = tenant.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// One external sign-in provider a deployment offers.
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalProvider {
    /// The identifier in the sign-in route and the callback address.
    pub id: String,
    /// The protocol endpoints the provider speaks.
    pub kind: ExternalProviderKind,
    /// The label the sign-in page shows; a preset defaults to its brand.
    pub display_name: String,
    /// The public client identifier the provider issued.
    pub client_id: String,
    /// The confidential client's secret, read from `client_secret_env`.
    pub client_secret: String,
    /// The OpenID Connect issuer; present only for `kind = "oidc"`.
    pub issuer: Option<String>,
    /// The Microsoft Entra ID tenant; present only for `kind = "microsoft"`,
    /// and lowercase: one of `common`, `organizations`, `consumers`, or the
    /// tenant's GUID.
    pub tenant: Option<String>,
    /// The scopes the authorization request asks for.
    pub scopes: Vec<String>,
    /// The email domains this provider admits; empty admits every domain.
    pub allowed_email_domains: Vec<String>,
    /// Whether this provider creates an account; absent follows the
    /// deployment's registration mode.
    pub allow_sign_up: Option<bool>,
    /// Whether this OpenID Connect provider admits an identity whose
    /// `email_verified` claim is absent or false.
    pub trust_unverified_email: bool,
    /// Optional override for whether this provider requires an email address
    /// (`[[auth.providers]] require_email`). `None` follows the deployment's
    /// `require_email` policy; a non-empty `allowed_email_domains` always
    /// requires a verified email.
    pub require_email: Option<bool>,
}

impl std::fmt::Debug for ExternalProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A configuration printed for a log must not print its secret: the
        // deployment's environment variable is the only place the value lives
        // outside the token request.
        formatter
            .debug_struct("ExternalProvider")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("display_name", &self.display_name)
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("issuer", &self.issuer)
            .field("tenant", &self.tenant)
            .field("scopes", &self.scopes)
            .field("allowed_email_domains", &self.allowed_email_domains)
            .field("allow_sign_up", &self.allow_sign_up)
            .field("trust_unverified_email", &self.trust_unverified_email)
            .field("require_email", &self.require_email)
            .finish()
    }
}

impl ExternalProvider {
    /// Returns the callback address this provider redirects to.
    #[must_use]
    pub fn redirect_uri(&self, origin: &str) -> String {
        format!(
            "{}/api/host/oauth/{}/callback",
            origin.trim_end_matches('/'),
            self.id
        )
    }

    /// Returns the name the sign-in page shows for this provider.
    ///
    /// A preset may omit `display_name`; the brand name is its default.
    #[must_use]
    pub fn brand_display_name(&self) -> &str {
        if !self.display_name.is_empty() {
            return &self.display_name;
        }
        match self.kind {
            ExternalProviderKind::Google => "Google",
            ExternalProviderKind::GitHub => "GitHub",
            ExternalProviderKind::Microsoft => "Microsoft",
            ExternalProviderKind::Oidc => &self.display_name,
        }
    }

    /// Returns the Microsoft tenant mode this provider signs in against, or
    /// `None` for every other provider.
    ///
    /// A parsed configuration normalized `tenant` to a sentinel or a GUID, so
    /// the only tenant that is not a sentinel is one tenant's id; an
    /// un-normalized value is read as `Single`, which token verification then
    /// refuses unless it is exactly the configured issuer.
    #[must_use]
    pub fn microsoft_tenant_mode(&self) -> Option<MicrosoftTenantMode> {
        if self.kind != ExternalProviderKind::Microsoft {
            return None;
        }
        Some(match self.tenant.as_deref() {
            Some("organizations") => MicrosoftTenantMode::Organizations,
            Some("consumers") => MicrosoftTenantMode::Consumers,
            Some("common") | None => MicrosoftTenantMode::Common,
            Some(_) => MicrosoftTenantMode::Single,
        })
    }

    /// Returns whether this provider requires a verified email address under
    /// the deployment's effective `require_email` policy.
    #[must_use]
    pub fn requires_email(&self, deployment_requires_email: bool) -> bool {
        !self.allowed_email_domains.is_empty()
            || self.require_email.unwrap_or(deployment_requires_email)
    }
}

impl AuthConfig {
    /// Returns the provider with this identifier.
    #[must_use]
    pub fn provider(&self, id: &str) -> Option<&ExternalProvider> {
        self.providers.iter().find(|provider| provider.id == id)
    }

    /// Returns whether this provider may create an account at sign-in.
    ///
    /// A provider's `allow_sign_up` wins; an absent value follows the
    /// deployment's registration mode.
    #[must_use]
    pub fn allows_sign_up(&self, provider: &ExternalProvider, deployment_open: bool) -> bool {
        provider.allow_sign_up.unwrap_or(deployment_open)
    }

    /// Refuses external sign-in and Hosted auth overrides on a Local deployment.
    pub fn validate_for(&self, deployment: DeploymentMode) -> Result<(), ConfigError> {
        if deployment != DeploymentMode::Local
            || (self.password_login
                && self.require_email.is_none()
                && !self.initial_credit_invited_only
                && self.providers.is_empty())
        {
            return Ok(());
        }

        Err(ConfigError::Invalid(
            "a Local deployment does not offer external sign-in; the [auth] section belongs to a Hosted deployment"
                .to_owned(),
        ))
    }
}

/// What a deployment's client surface offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UxMode {
    /// One Space: the deployment hides its directory and enters that Space.
    #[default]
    Single,
    /// Many Spaces: the deployment lists them, reports quotas, and runs the
    /// Operator view.
    Multi,
}

/// How one origin's requests reach the Control Plane and the Spaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressMode {
    /// One origin serves `/api/host/*` and the default Space, so a browser
    /// shares one Host Session cookie with both.
    SingleOrigin {
        /// The address of the one Space this deployment hosts.
        default_address: String,
    },
    /// The root domain serves the Control Plane and each Space answers on its
    /// own `<address>.<domain>` subdomain.
    Subdomain {
        /// The public root domain, such as `neha.example.com`.
        domain: String,
    },
}

impl Default for AddressMode {
    fn default() -> Self {
        Self::SingleOrigin {
            default_address: DEFAULT_SPACE_ADDRESS.to_owned(),
        }
    }
}

/// Public Page snapshots and the links channel deliveries may send to them.
///
/// Both values are deployment settings read from the environment:
/// `NEHA_PUBLIC_PAGES_ORIGIN` names the public origin that serves published
/// snapshots, and `NEHA_ALLOW_PUBLIC_PAGE_LINKS` says whether a channel
/// delivery may link to one. A deployment that names no origin keeps public
/// Pages off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublicPagesConfig {
    /// The public origin that serves published Page snapshots, such as
    /// `https://pages.example.com`, without a trailing slash.
    pub origin: Option<String>,
    /// Whether a channel delivery may link to a Page's public snapshot.
    pub allow_public_page_links: bool,
}

/// What one public-pages origin may be.
const PUBLIC_PAGES_ORIGIN_RULE: &str = "must be an http:// or https:// origin without a path, query, fragment, or credentials; plain http is allowed only on a loopback address";

impl PublicPagesConfig {
    /// Validates and normalizes one public-pages origin, or returns the rule
    /// it broke.
    ///
    /// The origin names a host and nothing else: no path, query, fragment,
    /// user name, or password. `https` is required everywhere except on a
    /// loopback address (`localhost`, `127.0.0.1`, `::1`), where `http`
    /// serves a local test of a hosted deployment. A trailing slash is
    /// trimmed and the host is lowercased, so one origin has one spelling.
    pub fn parse_origin(raw: &str) -> Result<String, String> {
        let refused = || Err(PUBLIC_PAGES_ORIGIN_RULE.to_owned());
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return refused();
        }
        let origin = url::Url::parse(trimmed).map_err(|_| PUBLIC_PAGES_ORIGIN_RULE.to_owned())?;
        let transport = match origin.scheme() {
            "https" => origin.has_host(),
            "http" => origin.has_host() && url_is_loopback(&origin),
            _ => false,
        };
        if !transport
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
            || !origin.username().is_empty()
            || origin.password().is_some()
        {
            return refused();
        }

        Ok(origin.to_string().trim_end_matches('/').to_owned())
    }

    /// Reads the deployment-wide public Pages origin from
    /// `NEHA_PUBLIC_PAGES_ORIGIN`.
    ///
    /// A deployment, its Gateway, and each Space read the same variable, so
    /// one origin has one spelling and one validation across processes. An
    /// unset or blank value means no origin.
    pub fn origin_from_env_lookup(
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Option<String>, ConfigError> {
        let Some(value) = lookup("NEHA_PUBLIC_PAGES_ORIGIN") else {
            return Ok(None);
        };
        let value = value.into_string().map_err(|_| {
            ConfigError::Invalid("NEHA_PUBLIC_PAGES_ORIGIN is not UTF-8".to_owned())
        })?;
        if value.trim().is_empty() {
            return Ok(None);
        }
        Self::parse_origin(&value)
            .map(Some)
            .map_err(|detail| ConfigError::Invalid(format!("NEHA_PUBLIC_PAGES_ORIGIN {detail}")))
    }

    /// Returns the lowercased bare host name one normalized origin names.
    #[must_use]
    pub fn origin_host(origin: &str) -> Option<String> {
        let host = url::Url::parse(origin).ok()?.host_str()?.to_owned();
        Some(bare_host(&host).trim_end_matches('.').to_ascii_lowercase())
    }

    /// Returns whether a request host name (without a port) names one
    /// normalized public origin's host.
    ///
    /// A public origin is matched on its host name because browser cookie
    /// identity ignores scheme and port; the deployment routers already parse
    /// the request `Host` into a bare host name before calling this.
    #[must_use]
    pub fn origin_matches_host(origin: &str, hostname: &str) -> bool {
        Self::origin_host(origin).is_some_and(|expected| {
            bare_host(hostname.trim())
                .trim_end_matches('.')
                .eq_ignore_ascii_case(&expected)
        })
    }

    /// Refuses a public-pages origin that would share a browser host (and so
    /// a cookie boundary) with the deployment's root domain or its Spaces.
    ///
    /// Cookie identity ignores scheme and port, so only the host names are
    /// compared: the public origin may be neither `domain` itself nor, when
    /// Spaces answer on `<address>.<domain>` subdomains, any host inside that
    /// wildcard namespace.
    pub fn check_origin_isolation(
        origin: &str,
        domain: &str,
        space_subdomains: bool,
    ) -> Result<(), String> {
        let Some(public_host) = Self::origin_host(origin) else {
            return Err(PUBLIC_PAGES_ORIGIN_RULE.to_owned());
        };
        let domain = bare_host(domain.trim())
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if domain.is_empty() {
            return Ok(());
        }
        let inside_wildcard = space_subdomains
            && public_host.len() > domain.len()
            && public_host.ends_with(&domain)
            && public_host.as_bytes()[public_host.len() - domain.len() - 1] == b'.';
        if public_host == domain || inside_wildcard {
            return Err(
                "public_pages.origin must differ from the deployment domain and its Space subdomains"
                    .to_owned(),
            );
        }
        Ok(())
    }

    /// Whether a public snapshot link names its Space in the URL path.
    ///
    /// A Standalone SingleOrigin deployment keeps `/p/<token>` for its one
    /// default Space. A multi-Space Subdomain deployment and every Cluster
    /// deployment serve several Spaces from one public origin and route by
    /// the immutable Space id, so their links are `/p/<space_id>/<token>`.
    #[must_use]
    pub fn link_is_space_scoped(deployment: DeploymentMode, address_mode: &AddressMode) -> bool {
        deployment == DeploymentMode::Cluster
            || matches!(address_mode, AddressMode::Subdomain { .. })
    }

    /// Builds the public snapshot link for one token under this deployment's
    /// route shape.
    #[must_use]
    pub fn public_link_url(
        origin: &str,
        token: &str,
        deployment: DeploymentMode,
        address_mode: &AddressMode,
        space_id: &str,
    ) -> String {
        let space_scoped = Self::link_is_space_scoped(deployment, address_mode);
        Self::snapshot_link_url(origin, "p", token, space_scoped, space_id)
    }

    /// Builds the public Bot template link for one token, or returns `None`
    /// when this configuration names no public origin.
    ///
    /// The link uses the same public origin and route shape as a Page
    /// snapshot, only under the `/t/` prefix: `/t/<token>` on a Standalone
    /// SingleOrigin deployment, or `/t/<space_id>/<token>` when the deployment
    /// scopes links by Space id. Callers still apply [`Self::enabled`] for the
    /// deployment before returning the link.
    #[must_use]
    pub fn public_template_link(
        &self,
        space_scoped: bool,
        space_id: &str,
        token: &str,
    ) -> Option<String> {
        let origin = self.origin.as_deref()?;
        Some(Self::snapshot_link_url(
            origin,
            "t",
            token,
            space_scoped,
            space_id,
        ))
    }

    /// Builds the 24-hour temporary chat link for one token under `/c/`, or
    /// returns `None` when this configuration names no public origin.
    #[must_use]
    pub fn public_temp_chat_link(
        &self,
        space_scoped: bool,
        space_id: &str,
        token: &str,
    ) -> Option<String> {
        let origin = self.origin.as_deref()?;
        Some(Self::snapshot_link_url(
            origin,
            "c",
            token,
            space_scoped,
            space_id,
        ))
    }

    /// Puts one token under a public snapshot route prefix and Space scope.
    fn snapshot_link_url(
        origin: &str,
        route: &str,
        token: &str,
        space_scoped: bool,
        space_id: &str,
    ) -> String {
        let origin = origin.trim_end_matches('/');
        if space_scoped {
            format!("{origin}/{route}/{space_id}/{token}")
        } else {
            format!("{origin}/{route}/{token}")
        }
    }

    /// Whether public Pages can be served in this deployment.
    ///
    /// Every Hosted deployment (Standalone or Cluster, SingleOrigin or
    /// Subdomain) serves public Pages when it names an origin and allows
    /// links. A Local deployment never serves them, even with both set.
    #[must_use]
    pub fn enabled(&self, mode: DeploymentMode, _address_mode: &AddressMode) -> bool {
        mode != DeploymentMode::Local && self.origin.is_some() && self.allow_public_page_links
    }
}

/// One Operator-configured exception in `NEHA_OUTBOUND_ALLOWLIST`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutboundAllowEntry {
    /// An IPv4 or IPv6 address or CIDR prefix (for example `10.20.0.0/16` or `198.18.0.0/15`).
    Cidr {
        /// The masked network address.
        network: IpAddr,
        /// The prefix length in bits (`0..=32` for IPv4, `0..=128` for IPv6).
        prefix_len: u8,
    },
    /// An exact lowercase hostname (for example `mcp.corp.internal`).
    Host(String),
    /// A wildcard hostname suffix (`*.corp.internal` matches `a.corp.internal`, not `corp.internal`).
    WildcardHost(String),
}

impl OutboundAllowEntry {
    /// Parses one CIDR, IP literal, exact hostname, or `*.suffix` entry.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("entry must not be empty".to_owned());
        }
        if let Some((addr_part, prefix_part)) = trimmed.split_once('/') {
            if prefix_part.contains('/') {
                return Err(format!("invalid CIDR entry {trimmed:?}"));
            }
            let ip: IpAddr = bare_host(addr_part)
                .parse()
                .map_err(|_| format!("invalid CIDR address in {trimmed:?}"))?;
            let prefix_len: u8 = prefix_part
                .parse()
                .map_err(|_| format!("invalid CIDR prefix length in {trimmed:?}"))?;
            return match ip {
                IpAddr::V4(v4) if prefix_len <= 32 => Ok(Self::Cidr {
                    network: IpAddr::V4(mask_ipv4(v4, prefix_len)),
                    prefix_len,
                }),
                IpAddr::V6(v6) if prefix_len <= 128 => Ok(Self::Cidr {
                    network: IpAddr::V6(mask_ipv6(v6, prefix_len)),
                    prefix_len,
                }),
                _ => Err(format!("CIDR prefix length out of range in {trimmed:?}")),
            };
        }
        if let Ok(ip) = bare_host(trimmed).parse::<IpAddr>() {
            let prefix_len = match ip {
                IpAddr::V4(_) => 32,
                IpAddr::V6(_) => 128,
            };
            return Ok(Self::Cidr {
                network: ip,
                prefix_len,
            });
        }
        let normalized = trimmed
            .strip_suffix('.')
            .unwrap_or(trimmed)
            .to_ascii_lowercase();
        if let Some(suffix) = normalized.strip_prefix("*.") {
            if !valid_hostname(suffix) {
                return Err(format!("invalid wildcard host {trimmed:?}"));
            }
            return Ok(Self::WildcardHost(suffix.to_owned()));
        }
        if !valid_hostname(&normalized) || normalized.parse::<IpAddr>().is_ok() {
            return Err(format!("invalid host or CIDR entry {trimmed:?}"));
        }
        Ok(Self::Host(normalized))
    }

    /// Whether this entry explicitly permits `host` by name.
    #[must_use]
    pub fn matches_host(&self, host: &str) -> bool {
        let normalized = normalize_host(host);
        if normalized.is_empty() {
            return false;
        }
        match self {
            Self::Host(expected) => normalized == *expected,
            Self::WildcardHost(suffix) => {
                normalized.len() > suffix.len() + 1
                    && normalized.ends_with(suffix.as_str())
                    && normalized.as_bytes()[normalized.len() - suffix.len() - 1] == b'.'
            }
            Self::Cidr { .. } => false,
        }
    }

    /// Whether this entry permits the resolved or literal `address`.
    #[must_use]
    pub fn matches_ip(&self, address: IpAddr) -> bool {
        let Self::Cidr {
            network,
            prefix_len,
        } = *self
        else {
            return false;
        };
        match (network, address) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => ipv4_in_cidr(ip, net, prefix_len),
            (IpAddr::V4(net), IpAddr::V6(ip)) => ip
                .to_ipv4_mapped()
                .is_some_and(|mapped| ipv4_in_cidr(mapped, net, prefix_len)),
            (IpAddr::V6(net), IpAddr::V6(ip)) => ipv6_in_cidr(ip, net, prefix_len),
            (IpAddr::V6(_), IpAddr::V4(_)) => false,
        }
    }
}

/// Policy flags controlling private network egress and account sign-in
/// identifiers.
#[derive(Clone, PartialEq, Eq)]
pub struct SecurityPolicy {
    /// Whether an Account signs in with an email address. Local deployments
    /// sign in with a username instead.
    pub require_email: bool,
    /// Whether a tenant-configured Provider, MCP server, or package index may
    /// name a private or loopback address. A multi-Space deployment reaches
    /// public addresses only and follows no redirect unless overridden by
    /// `NEHA_ALLOW_PRIVATE_ENDPOINTS`, `NEHA_OUTBOUND_ALLOWLIST`, or
    /// `NEHA_OUTBOUND_PROXY`.
    pub allow_private_endpoints: bool,
    /// Optional HTTP(S) proxy dedicated to tenant outbound requests
    /// (`NEHA_OUTBOUND_PROXY`). When set, tenant requests route through this
    /// proxy and delegate egress filtering to it.
    pub outbound_proxy: Option<Arc<str>>,
    /// Optional allowlist of CIDRs, IPs, and hostnames
    /// (`NEHA_OUTBOUND_ALLOWLIST`) admitted when `allow_private_endpoints` is
    /// false.
    pub outbound_allowlist: Arc<[OutboundAllowEntry]>,
}

impl fmt::Debug for SecurityPolicy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SecurityPolicy")
            .field("require_email", &self.require_email)
            .field("allow_private_endpoints", &self.allow_private_endpoints)
            .field(
                "outbound_proxy",
                &self.outbound_proxy.as_ref().map(|_| "<redacted>"),
            )
            .field("outbound_allowlist", &self.outbound_allowlist)
            .finish()
    }
}

impl SecurityPolicy {
    /// Returns an Operator-trusted egress policy for Deployment-owned
    /// Providers, keeping the sign-in rules unchanged.
    #[must_use]
    pub fn trusted_operator(&self) -> Self {
        Self {
            require_email: self.require_email,
            allow_private_endpoints: true,
            outbound_proxy: None,
            outbound_allowlist: Arc::from([]),
        }
    }
}

impl Default for SecurityPolicy {
    fn default() -> Self {
        Self {
            require_email: false,
            allow_private_endpoints: true,
            outbound_proxy: None,
            outbound_allowlist: Arc::from([]),
        }
    }
}

/// The resolved policy one deployment runs under.
///
/// The policy is one value rather than a process-wide observation, so a test
/// or a second Space in the same process cannot change another's rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeploymentPolicy {
    /// What a client of this deployment sees.
    pub ux_mode: UxMode,
    /// How this deployment splits requests between its planes.
    pub address_mode: AddressMode,
    /// The sign-in and egress rules this deployment enforces.
    pub security: SecurityPolicy,
    /// The most Spaces this deployment hosts, or none for the default.
    pub max_spaces: Option<u32>,
    /// Whether Operators on a multi-Space deployment may assign an independent
    /// custom HTTPS domain to individual Spaces (`NEHA_ALLOW_CUSTOM_SPACE_DOMAINS`).
    pub allow_custom_space_domains: bool,
}

impl DeploymentPolicy {
    /// Resolves the policy a deployment runs under before it opens a listener.
    ///
    /// `multi_space` is the Operator's request to host many Spaces, `domain`
    /// is the public host that request needs, and `max_spaces` is its Space
    /// limit. `worker_backed` and `containerized` no longer change any policy
    /// rule now that Space keeps no local-process MCP sandbox; callers keep
    /// passing them so their deployment plans stay one shape.
    pub fn resolve(
        deployment: DeploymentMode,
        multi_space: bool,
        domain: Option<&str>,
        _worker_backed: bool,
        _containerized: bool,
        max_spaces: Option<u32>,
    ) -> Result<Self, ConfigError> {
        if multi_space {
            let domain = domain
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    ConfigError::Invalid(
                        "a multi-Space deployment needs a public domain".to_owned(),
                    )
                })?;
            return Ok(Self {
                ux_mode: UxMode::Multi,
                address_mode: AddressMode::Subdomain {
                    domain: domain.to_owned(),
                },
                security: SecurityPolicy {
                    require_email: true,
                    allow_private_endpoints: false,
                    outbound_proxy: None,
                    outbound_allowlist: Arc::from([]),
                },
                max_spaces,
                allow_custom_space_domains: false,
            });
        }
        Ok(Self {
            ux_mode: UxMode::Single,
            address_mode: AddressMode::SingleOrigin {
                default_address: DEFAULT_SPACE_ADDRESS.to_owned(),
            },
            security: SecurityPolicy {
                require_email: deployment != DeploymentMode::Local,
                allow_private_endpoints: true,
                outbound_proxy: None,
                outbound_allowlist: Arc::from([]),
            },
            max_spaces: Some(1),
            allow_custom_space_domains: false,
        })
    }

    /// Enables or disables Operator-configured custom Space domains.
    ///
    /// Custom Space domains only apply to multi-Space (`AddressMode::Subdomain`)
    /// deployments; a single-Space deployment serves its sole Space on its root
    /// origin directly and keeps this flag `false`.
    #[must_use]
    pub fn with_custom_space_domains(mut self, allow: bool) -> Self {
        self.allow_custom_space_domains =
            allow && matches!(self.address_mode, AddressMode::Subdomain { .. });
        self
    }

    /// Applies an explicit Hosted `require_email` override on top of the
    /// topology default. Local deployments always remain username-only.
    #[must_use]
    pub fn with_require_email(
        mut self,
        deployment: DeploymentMode,
        require_email: Option<bool>,
    ) -> Self {
        if deployment != DeploymentMode::Local
            && let Some(value) = require_email
        {
            self.security.require_email = value;
        }
        self
    }

    /// Applies an explicit private-endpoint override on top of the resolved defaults.
    #[must_use]
    pub fn with_private_endpoints(mut self, allow: Option<bool>) -> Self {
        if let Some(allow) = allow {
            self.security.allow_private_endpoints = allow;
        }
        self
    }

    /// Routes tenant outbound requests through one dedicated HTTP(S) proxy.
    #[must_use]
    pub fn with_outbound_proxy(mut self, proxy: Option<String>) -> Self {
        self.security.outbound_proxy = proxy.map(Arc::from);
        self
    }

    /// Adds Operator-allowlisted CIDRs, IPs, and hostnames to the tenant egress policy.
    ///
    /// A non-empty allowlist switches private-endpoint filtering on (fail-closed)
    /// so single-Space deployments refuse every other non-public range unless
    /// `NEHA_ALLOW_PRIVATE_ENDPOINTS` explicitly overrides it afterwards.
    #[must_use]
    pub fn with_outbound_allowlist(mut self, entries: Vec<OutboundAllowEntry>) -> Self {
        if !entries.is_empty() {
            self.security.allow_private_endpoints = false;
        }
        self.security.outbound_allowlist = Arc::from(entries);
        self
    }
}

/// Returns the host without brackets around an IPv6 literal.
#[doc(hidden)]
pub fn bare_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

fn normalize_host(host: &str) -> String {
    let bare = bare_host(host.trim());
    bare.strip_suffix('.').unwrap_or(bare).to_ascii_lowercase()
}

fn valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

fn mask_ipv4(address: Ipv4Addr, prefix_len: u8) -> Ipv4Addr {
    if prefix_len == 0 {
        return Ipv4Addr::UNSPECIFIED;
    }
    let mask = !0_u32 << (32 - prefix_len);
    Ipv4Addr::from(u32::from(address) & mask)
}

fn mask_ipv6(address: Ipv6Addr, prefix_len: u8) -> Ipv6Addr {
    if prefix_len == 0 {
        return Ipv6Addr::UNSPECIFIED;
    }
    let mask = !0_u128 << (128 - prefix_len);
    Ipv6Addr::from(u128::from(address) & mask)
}

fn ipv4_in_cidr(ip: Ipv4Addr, network: Ipv4Addr, prefix_len: u8) -> bool {
    if prefix_len > 32 {
        return false;
    }
    prefix_len == 0 || ((u32::from(ip) ^ u32::from(network)) >> (32 - prefix_len)) == 0
}

fn ipv6_in_cidr(ip: Ipv6Addr, network: Ipv6Addr, prefix_len: u8) -> bool {
    if prefix_len > 128 {
        return false;
    }
    prefix_len == 0 || ((u128::from(ip) ^ u128::from(network)) >> (128 - prefix_len)) == 0
}

#[cfg(test)]
mod tests {
    use super::{AddressMode, DeploymentMode, PublicPagesConfig};

    #[test]
    fn a_public_pages_origin_is_one_host_and_nothing_else() {
        for (raw, normalized) in [
            ("https://pages.example.com", "https://pages.example.com"),
            (" https://pages.example.com/ ", "https://pages.example.com"),
            (
                "https://PAGES.Example.com:443/",
                "https://pages.example.com",
            ),
            ("http://localhost:8090", "http://localhost:8090"),
            ("http://127.0.0.1:8090/", "http://127.0.0.1:8090"),
            ("http://[::1]:8090", "http://[::1]:8090"),
        ] {
            assert_eq!(
                PublicPagesConfig::parse_origin(raw).unwrap(),
                normalized,
                "{raw:?}"
            );
        }
        for bad in [
            "",
            "   ",
            "pages.example.com",
            "ftp://pages.example.com",
            "http://pages.example.com",
            "https://",
            "https://pages.example.com/pages",
            "https://pages.example.com?p=1",
            "https://pages.example.com/#top",
            "https://user:pw@pages.example.com",
            "https://pages.example.com\n.evil.example.com",
        ] {
            assert!(
                PublicPagesConfig::parse_origin(bad).is_err(),
                "{bad:?} must be refused"
            );
        }
    }

    #[test]
    fn public_pages_need_a_hosted_deployment_an_origin_and_the_link_switch() {
        let off = PublicPagesConfig::default();
        assert_eq!(off.origin, None);
        assert!(!off.allow_public_page_links);
        let single = AddressMode::default();
        let subdomain = AddressMode::Subdomain {
            domain: "neha.example.com".to_owned(),
        };
        for mode in [
            DeploymentMode::Local,
            DeploymentMode::Standalone,
            DeploymentMode::Cluster,
        ] {
            assert!(!off.enabled(mode, &single));
            assert!(!off.enabled(mode, &subdomain));
        }

        let on = PublicPagesConfig {
            origin: Some("https://pages.example.com".to_owned()),
            allow_public_page_links: true,
        };
        assert!(!on.enabled(DeploymentMode::Local, &single));
        assert!(on.enabled(DeploymentMode::Standalone, &single));
        assert!(on.enabled(DeploymentMode::Cluster, &single));
        assert!(on.enabled(DeploymentMode::Standalone, &subdomain));
        assert!(on.enabled(DeploymentMode::Cluster, &subdomain));
        assert!(
            !PublicPagesConfig {
                allow_public_page_links: false,
                ..on.clone()
            }
            .enabled(DeploymentMode::Standalone, &single)
        );
        assert!(
            !PublicPagesConfig { origin: None, ..on }.enabled(DeploymentMode::Standalone, &single)
        );
    }

    #[test]
    fn a_public_pages_origin_never_shares_a_host_with_the_deployment() {
        use super::PublicPagesConfig;

        // The deployment root domain is reserved in every topology, whatever
        // the scheme or port a request spells it with.
        for origin in [
            "https://neha.example.com",
            "https://neha.example.com:8443",
            "http://neha.example.com",
            "https://NEHA.Example.COM.",
        ] {
            assert!(
                PublicPagesConfig::check_origin_isolation(origin, "neha.example.com", false)
                    .is_err(),
                "{origin} must not be the deployment domain"
            );
            assert!(
                PublicPagesConfig::check_origin_isolation(origin, "neha.example.com", true)
                    .is_err(),
                "{origin} must stay outside the Space wildcard too"
            );
        }
        // A Subdomain deployment owns every `<address>.<domain>` host, so a
        // public origin there would compete with a Space's session cookies.
        for origin in [
            "https://team.neha.example.com",
            "https://a.b.neha.example.com",
            "https://TEAM.NEHA.EXAMPLE.COM:8443",
        ] {
            assert!(
                PublicPagesConfig::check_origin_isolation(origin, "neha.example.com", true)
                    .is_err(),
                "{origin} must stay outside the Space wildcard"
            );
        }
        // A SingleOrigin deployment reserves only the root domain; a sibling
        // host or a label suffix that is not a subdomain stays usable.
        for origin in [
            "https://pages.example.com",
            "https://neha.example.com.evil.test",
            "https://evilneha.example.com",
        ] {
            assert!(
                PublicPagesConfig::check_origin_isolation(origin, "neha.example.com", true).is_ok(),
                "{origin} is outside the deployment namespace"
            );
        }
        assert!(
            PublicPagesConfig::check_origin_isolation(
                "https://team.neha.example.com",
                "neha.example.com",
                false
            )
            .is_ok(),
            "a SingleOrigin deployment reserves no Space subdomain namespace"
        );
    }

    #[test]
    fn public_links_name_the_space_only_outside_standalone_single_origin() {
        use super::{AddressMode, DeploymentMode, PublicPagesConfig};

        let single = AddressMode::SingleOrigin {
            default_address: "default".to_owned(),
        };
        let subdomain = AddressMode::Subdomain {
            domain: "neha.example.com".to_owned(),
        };
        let space_id = "01890a5d-ac96-774b-bcce-b302099a8057";
        let token = "tok";
        assert_eq!(
            PublicPagesConfig::public_link_url(
                "https://pages.example.com/",
                token,
                DeploymentMode::Standalone,
                &single,
                space_id,
            ),
            "https://pages.example.com/p/tok",
            "the Standalone SingleOrigin link stays byte-compatible"
        );
        for (deployment, address_mode) in [
            (DeploymentMode::Standalone, &subdomain),
            (DeploymentMode::Cluster, &single),
            (DeploymentMode::Cluster, &subdomain),
        ] {
            assert_eq!(
                PublicPagesConfig::public_link_url(
                    "https://pages.example.com",
                    token,
                    deployment,
                    address_mode,
                    space_id,
                ),
                format!("https://pages.example.com/p/{space_id}/tok"),
                "{deployment:?} {address_mode:?} routes by Space id"
            );
        }
    }

    #[test]
    fn public_template_links_share_the_public_origin_and_route_shape() {
        use super::PublicPagesConfig;

        let space_id = "01890a5d-ac96-774b-bcce-b302099a8057";
        let config = PublicPagesConfig {
            origin: Some("https://pages.example.com/".to_owned()),
            allow_public_page_links: true,
        };
        assert_eq!(
            config
                .public_template_link(false, "ignored", "tok")
                .as_deref(),
            Some("https://pages.example.com/t/tok")
        );
        assert_eq!(
            config.public_template_link(true, space_id, "tok"),
            Some(format!("https://pages.example.com/t/{space_id}/tok"))
        );
        assert_eq!(
            PublicPagesConfig::default().public_template_link(false, space_id, "tok"),
            None,
            "a deployment without a public origin has no template link"
        );
    }

    #[test]
    fn a_public_origin_matches_only_its_own_host_name() {
        use super::PublicPagesConfig;

        assert!(PublicPagesConfig::origin_matches_host(
            "https://pages.example.com",
            "pages.example.com"
        ));
        assert!(PublicPagesConfig::origin_matches_host(
            "https://PAGES.Example.com/",
            "Pages.Example.COM."
        ));
        assert!(!PublicPagesConfig::origin_matches_host(
            "https://pages.example.com",
            "other.example.com"
        ));
        assert!(!PublicPagesConfig::origin_matches_host(
            "https://pages.example.com",
            "team.pages.example.com"
        ));
    }
    #[test]
    fn concurrency_resolution_prefers_space_override_then_ceiling() {
        use super::{LimitsConfig, SpaceLimitCeilings, SpaceLimitsOverride};
        let base = LimitsConfig {
            max_concurrent_runs_per_bot: 6,
            max_concurrent_subagents: 8,
            automations_concurrent: 5,
            ..LimitsConfig::default()
        };
        let resolved = base.resolve_concurrency(None, &SpaceLimitCeilings::default());
        assert_eq!(resolved.max_concurrent_runs_per_bot, 6);
        assert_eq!(resolved.max_concurrent_subagents, 8);
        assert_eq!(resolved.automations_concurrent, 5);

        let only_runs = SpaceLimitsOverride {
            max_concurrent_runs_per_bot: Some(2),
            ..SpaceLimitsOverride::default()
        };
        let resolved = base.resolve_concurrency(Some(&only_runs), &SpaceLimitCeilings::default());
        assert_eq!(resolved.max_concurrent_runs_per_bot, 2);
        assert_eq!(resolved.max_concurrent_subagents, 8);
        assert_eq!(resolved.automations_concurrent, 5);

        let ceilings = SpaceLimitCeilings {
            max_concurrent_runs_per_bot: Some(4),
            max_concurrent_subagents: Some(3),
            automations_concurrent: Some(10),
        };
        let overrides = SpaceLimitsOverride {
            max_concurrent_runs_per_bot: Some(9),
            max_concurrent_subagents: None,
            automations_concurrent: Some(2),
        };
        let resolved = base.resolve_concurrency(Some(&overrides), &ceilings);
        assert_eq!(
            resolved.max_concurrent_runs_per_bot, 4,
            "an override above the ceiling clamps"
        );
        assert_eq!(
            resolved.max_concurrent_subagents, 3,
            "a baseline above the ceiling clamps"
        );
        assert_eq!(
            resolved.automations_concurrent, 2,
            "an override below the ceiling stands"
        );

        let defaults = LimitsConfig::default();
        let resolved = defaults.resolve_concurrency(None, &SpaceLimitCeilings::default());
        assert_eq!(
            (
                resolved.max_concurrent_runs_per_bot,
                resolved.max_concurrent_subagents,
                resolved.automations_concurrent
            ),
            (3, 4, 3),
            "built-in defaults stay 3 / 4 / 3"
        );
        let cloned = defaults.with_resolved_concurrency(resolved);
        assert_eq!(cloned.max_concurrent_runs_per_bot, 3);
        assert_eq!(cloned.run_max_actions, defaults.run_max_actions);
    }

    #[test]
    fn space_limits_override_round_trips_and_rejects_unknown_fields() {
        use super::SpaceLimitsOverride;
        let empty = SpaceLimitsOverride::default();
        assert!(empty.is_empty());
        assert_eq!(serde_json::to_value(empty).unwrap(), serde_json::json!({}));
        let set = SpaceLimitsOverride {
            max_concurrent_runs_per_bot: Some(4),
            max_concurrent_subagents: None,
            automations_concurrent: Some(2),
        };
        assert!(!set.is_empty());
        assert!(set.is_in_range());
        assert_eq!(
            serde_json::to_value(set).unwrap(),
            serde_json::json!({
                "max_concurrent_runs_per_bot": 4,
                "automations_concurrent": 2,
            })
        );
        assert!(
            serde_json::from_value::<SpaceLimitsOverride>(
                serde_json::json!({"max_concurrent_runs_per_bot": 4, "extra": true})
            )
            .is_err()
        );
        assert!(
            !SpaceLimitsOverride {
                max_concurrent_runs_per_bot: Some(0),
                ..SpaceLimitsOverride::default()
            }
            .is_in_range()
        );
    }
}
