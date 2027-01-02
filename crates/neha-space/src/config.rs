//! The Space's configuration file.
//!
//! One file, `<home>/config.toml`, names where the bytes of Files are stored,
//! where the model catalog comes from, and which package indexes the Admin
//! allows. An absent file means the defaults, so a Space that never needed S3
//! or a catalog override keeps working unchanged. Deployment-wide
//! `NEHA_STORAGE_*` values override the file's storage section. The file is
//! strict: an unknown key, an S3 field beside the local backend, or a malformed
//! value refuses the start instead of being ignored.

use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use neha::record::OAuthTokenAuthMethod;
use serde::Deserialize;

use crate::home::Home;
use crate::net::OutboundAllowEntry;
use neha_crypto::kek;

pub use neha::config::ConfigError;
pub use neha::config::DatabasePlan;
pub use neha::config::{
    AddressMode, AuthConfig, DEFAULT_SPACE_ADDRESS, DeploymentPolicy, ExternalProvider,
    ExternalProviderKind, MicrosoftTenantMode, UxMode, is_tenant_id,
};
pub use neha::config::{ApprovalsConfig, LimitsConfig, SpaceLimitCeilings};
pub use neha::config::{
    DeploymentPluginSeed, MAX_OAUTH_CLIENTS, McpConfig, OAuthClientConfig, PluginsConfig,
    PublicDirectoryKind, PublicPagesConfig, mcp_url_matches_allowed_domains,
    normalize_oauth_client_url, validate_allowed_mcp_domains, validate_plugins_config,
};
pub use neha::config::{S3Storage, Storage};
pub use neha::deployment::DeploymentMode;

/// The file a Space reads its configuration from.
const CONFIG_FILE: &str = "config.toml";

/// One Space's configuration.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Where the bytes of Files are stored.
    pub storage: Storage,
    /// Where the model catalog comes from and how long it stays fresh.
    pub catalog: CatalogConfig,
    /// What the Space does with the scripts a skill carries.
    pub skills: SkillsConfig,
    /// Where the Space may install a package from, and which package indexes
    /// it may read.
    pub plugins: PluginsConfig,
    /// How Auto review judges an action that would otherwise ask.
    pub approvals: ApprovalsConfig,
    /// Limits for work that waits without its User.
    pub limits: LimitsConfig,
    /// Optional Operator ceilings for the user-adjustable concurrency limits.
    pub ceilings: SpaceLimitCeilings,
    /// Which remote MCP servers the Operator preconfigured an OAuth client for.
    pub mcp: McpConfig,
    /// Whether public Page snapshots are served, and from which origin.
    pub public_pages: PublicPagesConfig,
    /// Feature flag startup overrides resolved from `[features]` and env.
    pub features: neha::flags::FlagRuleSet,
}

/// The configuration values a running Space uses after startup.
///
/// Startup owns the configuration file and the storage selection. The command
/// surface and Run pumps receive only these values, so neither needs a Home to
/// read a setting.
#[derive(Clone, Debug, Default)]
pub struct SpaceConfig {
    /// The deployment policy this Space runs under.
    pub policy: DeploymentPolicy,
    /// What the Space does with the scripts a skill carries.
    pub skills: SkillsConfig,
    /// Where the Space may install a package from, and which package indexes
    /// it may read.
    pub plugins: PluginsConfig,
    /// How Auto review judges an action that would otherwise ask.
    pub approvals: ApprovalsConfig,
    /// Limits for work that waits without its User.
    pub limits: LimitsConfig,
    /// Optional Operator ceilings for the user-adjustable concurrency limits.
    pub ceilings: SpaceLimitCeilings,
    /// Which remote MCP servers the Operator preconfigured an OAuth client for.
    pub mcp: McpConfig,
    /// Whether public Page snapshots are served, and from which origin.
    pub public_pages: PublicPagesConfig,
    /// Feature flag startup overrides resolved from `[features]` and env.
    pub features: neha::flags::FlagRuleSet,
}

impl SpaceConfig {
    /// Whether this Space serves public Page snapshots in `mode`.
    ///
    /// Every Hosted deployment has a public Page route; a Local deployment
    /// never serves one, even with an origin and the link switch configured.
    #[must_use]
    pub fn public_pages_enabled(&self, mode: DeploymentMode) -> bool {
        self.public_pages.enabled(mode, &self.policy.address_mode)
    }

    /// Builds the public read-only link for one snapshot token, or returns
    /// `None` when this Space cannot serve public Pages in `deployment`.
    ///
    /// A Standalone SingleOrigin link is `/p/<token>`; a Subdomain or Cluster
    /// deployment scopes the link by the immutable Space id,
    /// `/p/<space_id>/<token>`.
    #[must_use]
    pub fn public_pages_link(
        &self,
        deployment: DeploymentMode,
        space_id: &str,
        token: &str,
    ) -> Option<String> {
        if !self.public_pages_enabled(deployment) {
            return None;
        }
        let origin = self.public_pages.origin.as_deref()?;
        Some(PublicPagesConfig::public_link_url(
            origin,
            token,
            deployment,
            &self.policy.address_mode,
            space_id,
        ))
    }

    /// Builds the public read-only link for one published Bot template, or
    /// returns `None` when this Space cannot serve public links in
    /// `deployment`.
    ///
    /// The gate and route shape match [`Self::public_pages_link`]: a
    /// Standalone SingleOrigin link is `/t/<token>`, while a Subdomain or
    /// Cluster deployment scopes the link by the immutable Space id,
    /// `/t/<space_id>/<token>`.
    #[must_use]
    pub fn public_template_link(
        &self,
        deployment: DeploymentMode,
        space_id: &str,
        token: &str,
    ) -> Option<String> {
        if !self.public_pages_enabled(deployment) {
            return None;
        }
        let space_scoped =
            PublicPagesConfig::link_is_space_scoped(deployment, &self.policy.address_mode);
        self.public_pages
            .public_template_link(space_scoped, space_id, token)
    }

    /// Builds the public temporary chat link for one Bot, or returns `None`
    /// when this Space cannot serve public links in `deployment`.
    ///
    /// The gate and route shape match [`Self::public_pages_link`]: a
    /// Standalone SingleOrigin link is `/c/<token>`, while a Subdomain or
    /// Cluster deployment scopes the link by the immutable Space id,
    /// `/c/<space_id>/<token>`.
    #[must_use]
    pub fn public_temp_chat_link(
        &self,
        deployment: DeploymentMode,
        space_id: &str,
        token: &str,
    ) -> Option<String> {
        if !self.public_pages_enabled(deployment) {
            return None;
        }
        let space_scoped =
            PublicPagesConfig::link_is_space_scoped(deployment, &self.policy.address_mode);
        self.public_pages
            .public_temp_chat_link(space_scoped, space_id, token)
    }
}

fn utf8_env(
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

pub use neha::compute_pool::{
    COMPUTE_POOL_MAX_LEN, DEFAULT_COMPUTE_POOL, default_compute_pool, valid_compute_pool,
};

/// Reads the optional `NEHA_DEFAULT_SPACE_QUOTA` environment default for open registration.
pub fn default_space_quota_from_env() -> Result<Option<u32>, ConfigError> {
    let Some(value) = std::env::var_os("NEHA_DEFAULT_SPACE_QUOTA") else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .ok_or_else(|| ConfigError::Invalid("NEHA_DEFAULT_SPACE_QUOTA is not UTF-8".to_owned()))?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let quota = trimmed.parse::<u32>().map_err(|_| {
        ConfigError::Invalid(
            "NEHA_DEFAULT_SPACE_QUOTA must be an integer between 0 and 100".to_owned(),
        )
    })?;
    if quota > 100 {
        return Err(ConfigError::Invalid(
            "NEHA_DEFAULT_SPACE_QUOTA must be an integer between 0 and 100".to_owned(),
        ));
    }
    Ok(Some(quota))
}

pub use neha_record::config::{
    CHANNEL_INBOUND_TTL_DAYS, COMMAND_TTL_DAYS, DEFAULT_EVENT_RETENTION_DAYS,
    DEFAULT_WORKSPACE_ARCHIVE_IDLE_DAYS, EVENT_RETENTION_MIN_EVENTS, EventRetentionPolicy,
    MAX_EVENT_RETENTION_DAYS, MAX_WORKSPACE_ARCHIVE_IDLE_DAYS, WorkspaceArchivePolicy,
};

/// Reads the `events` retention policy from `NEHA_EVENT_RETENTION_DAYS`.
///
/// Unset or empty defaults to [`DEFAULT_EVENT_RETENTION_DAYS`] (7 days). `0`
/// disables background `events` pruning while leaving 7-day `commands` receipt
/// TTL active. Malformed or out-of-range values refuse startup.
pub fn event_retention_policy_from_env() -> Result<EventRetentionPolicy, ConfigError> {
    event_retention_policy_from_lookup(|name| std::env::var_os(name))
}

pub(crate) fn event_retention_policy_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<EventRetentionPolicy, ConfigError> {
    let retention_days = match utf8_env(&mut lookup, "NEHA_EVENT_RETENTION_DAYS")? {
        None => DEFAULT_EVENT_RETENTION_DAYS,
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                DEFAULT_EVENT_RETENTION_DAYS
            } else {
                let days = trimmed.parse::<u32>().map_err(|_| {
                    ConfigError::Invalid(format!(
                        "NEHA_EVENT_RETENTION_DAYS must be an integer from 0 through {MAX_EVENT_RETENTION_DAYS} days"
                    ))
                })?;
                if days > MAX_EVENT_RETENTION_DAYS {
                    return Err(ConfigError::Invalid(format!(
                        "NEHA_EVENT_RETENTION_DAYS must be an integer from 0 through {MAX_EVENT_RETENTION_DAYS} days"
                    )));
                }
                days
            }
        }
    };
    Ok(EventRetentionPolicy { retention_days })
}

/// Reads the Workspace archive policy from the process environment.
///
/// `NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS` is an integer number of days from 0
/// through [`MAX_WORKSPACE_ARCHIVE_IDLE_DAYS`]; unset, empty, or `0` disables
/// archiving. A malformed value refuses the start, the same way every other
/// deployment setting is validated. `NEHA_WORKER_ALWAYS_ON` is read with the
/// same values as the Worker configuration, because an always-on deployment
/// never archives a Workspace.
pub fn workspace_archive_policy_from_env() -> Result<WorkspaceArchivePolicy, ConfigError> {
    workspace_archive_policy_from_lookup(|name| std::env::var_os(name))
}

pub(crate) fn workspace_archive_policy_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<WorkspaceArchivePolicy, ConfigError> {
    const CANONICAL_ENV: &str = "NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS";
    const LEGACY_ENV: &str = "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS";
    let (env_name, raw) = match utf8_env(&mut lookup, CANONICAL_ENV)? {
        Some(value) => (CANONICAL_ENV, Some(value)),
        None => match utf8_env(&mut lookup, LEGACY_ENV)? {
            Some(value) => {
                tracing::warn!(
                    legacy_env = LEGACY_ENV,
                    canonical_env = CANONICAL_ENV,
                    "deprecated environment variable is set; migrate to {CANONICAL_ENV}"
                );
                (LEGACY_ENV, Some(value))
            }
            None => (CANONICAL_ENV, None),
        },
    };
    let idle_days = match raw {
        None => DEFAULT_WORKSPACE_ARCHIVE_IDLE_DAYS,
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                DEFAULT_WORKSPACE_ARCHIVE_IDLE_DAYS
            } else {
                let days = trimmed.parse::<u32>().map_err(|_| {
                    ConfigError::Invalid(format!(
                        "{env_name} must be an integer from 0 through {MAX_WORKSPACE_ARCHIVE_IDLE_DAYS} days"
                    ))
                })?;
                if days > MAX_WORKSPACE_ARCHIVE_IDLE_DAYS {
                    return Err(ConfigError::Invalid(format!(
                        "{env_name} must be an integer from 0 through {MAX_WORKSPACE_ARCHIVE_IDLE_DAYS} days"
                    )));
                }
                days
            }
        }
    };
    let always_on = lookup("NEHA_WORKER_ALWAYS_ON")
        .and_then(|value| value.into_string().ok())
        .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes"));
    Ok(WorkspaceArchivePolicy {
        idle_days,
        enabled: !always_on,
    })
}

/// Reads the optional `NEHA_ALLOW_PRIVATE_ENDPOINTS` override.
pub fn private_endpoints_override_from_env() -> Result<Option<bool>, ConfigError> {
    private_endpoints_override_from_lookup(|name| std::env::var_os(name))
}

fn private_endpoints_override_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<bool>, ConfigError> {
    env_bool(&mut lookup, "NEHA_ALLOW_PRIVATE_ENDPOINTS")
}

/// Reads one boolean environment switch: `true`, `false`, `1`, or `0`, in any
/// case; unset or empty means no opinion. Any other value names its variable.
fn env_bool(
    lookup: &mut impl FnMut(&str) -> Option<std::ffi::OsString>,
    name: &str,
) -> Result<Option<bool>, ConfigError> {
    let Some(value) = utf8_env(lookup, name)? else {
        return Ok(None);
    };
    parse_env_bool_str(name, &value)
}

fn parse_env_bool_str(name: &str, raw: &str) -> Result<Option<bool>, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => Ok(None),
        "1" | "true" => Ok(Some(true)),
        "0" | "false" => Ok(Some(false)),
        _ => Err(ConfigError::Invalid(format!(
            "{name} must be \"true\", \"false\", \"1\", or \"0\""
        ))),
    }
}

/// Reads the optional `NEHA_OUTBOUND_PROXY` URL for tenant outbound HTTP traffic.
pub fn outbound_proxy_from_env() -> Result<Option<String>, ConfigError> {
    outbound_proxy_from_lookup(|name| std::env::var_os(name))
}

fn outbound_proxy_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<String>, ConfigError> {
    let Some(value) = utf8_env(&mut lookup, "NEHA_OUTBOUND_PROXY")? else {
        return Ok(None);
    };
    parse_outbound_proxy(&value)
}

/// Parses one `NEHA_OUTBOUND_PROXY` value.
pub(crate) fn parse_outbound_proxy(raw: &str) -> Result<Option<String>, ConfigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| {
        ConfigError::Invalid(
            "NEHA_OUTBOUND_PROXY must be a valid http:// or https:// URL".to_owned(),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.has_host()
        || parsed.fragment().is_some()
    {
        return Err(ConfigError::Invalid(
            "NEHA_OUTBOUND_PROXY must be an http:// or https:// URL with a host and no fragment"
                .to_owned(),
        ));
    }
    reqwest::Proxy::all(trimmed).map_err(|_| {
        ConfigError::Invalid("NEHA_OUTBOUND_PROXY is not a valid proxy URL".to_owned())
    })?;
    Ok(Some(trimmed.to_owned()))
}

/// Reads the optional `NEHA_OUTBOUND_ALLOWLIST` list of CIDRs, IPs, and hostnames.
pub fn outbound_allowlist_from_env() -> Result<Vec<OutboundAllowEntry>, ConfigError> {
    outbound_allowlist_from_lookup(|name| std::env::var_os(name))
}

fn outbound_allowlist_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<Vec<OutboundAllowEntry>, ConfigError> {
    let Some(value) = utf8_env(&mut lookup, "NEHA_OUTBOUND_ALLOWLIST")? else {
        return Ok(Vec::new());
    };
    parse_outbound_allowlist(&value)
}

/// Parses one comma-separated `NEHA_OUTBOUND_ALLOWLIST` value.
pub(crate) fn parse_outbound_allowlist(raw: &str) -> Result<Vec<OutboundAllowEntry>, ConfigError> {
    let mut entries = Vec::new();
    for item in raw.split(',') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed = OutboundAllowEntry::parse(trimmed)
            .map_err(|detail| ConfigError::Invalid(format!("NEHA_OUTBOUND_ALLOWLIST: {detail}")))?;
        entries.push(parsed);
    }
    Ok(entries)
}

pub use neha::catalog::CatalogConfig;
pub use neha_net::net::SecurityPolicy;

/// Whether this process runs inside the Space's container image.
///
/// The image sets the variable itself. The flag records the runtime boundary
/// on the deployment plan and startup options for diagnostics; Space no longer
/// runs a local-process MCP sandbox that the container boundary would refuse.
#[must_use]
#[doc(hidden)]
pub fn containerized_space() -> bool {
    containerized_from_lookup(|name| std::env::var_os(name))
}

pub(crate) fn containerized_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> bool {
    lookup("NEHA_CONTAINERIZED")
        .and_then(|value| value.into_string().ok())
        .is_some_and(|value| value == "1")
}

/// The default idle window before a Cluster Space passivates (5 minutes).
pub const DEFAULT_PASSIVATION_IDLE: Duration = Duration::from_secs(300);

fn passivation_idle_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Duration {
    lookup("NEHA_PASSIVATION_IDLE_SECONDS")
        .and_then(|value| value.into_string().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_PASSIVATION_IDLE)
}

fn local_push_relay_url_from_lookup(
    deployment: DeploymentMode,
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<String>, ConfigError> {
    if deployment != DeploymentMode::Local {
        return Ok(None);
    }
    let Some(value) = utf8_env(&mut lookup, "NEHA_PUSH_RELAY_URL")? else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    neha::routing::normalize_custom_relay_url(trimmed)
        .map(Some)
        .ok_or_else(|| {
            ConfigError::Invalid(
                "NEHA_PUSH_RELAY_URL must be an https origin or an https://host/api/push-relay URL"
                    .to_owned(),
            )
        })
}

fn gateway_url_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Option<String> {
    lookup("NEHA_GATEWAY_URL")
        .and_then(|value| value.into_string().ok())
        .map(|value| value.trim().trim_end_matches('/').to_owned())
        .filter(|value| !value.is_empty())
}

fn max_spaces_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<u32>, ConfigError> {
    let Some(value) = utf8_env(&mut lookup, "NEHA_MAX_SPACES")? else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed = trimmed.parse::<u32>().map_err(|_| {
        ConfigError::Invalid("NEHA_MAX_SPACES must be a whole number of Spaces".to_owned())
    })?;
    Ok((parsed > 0).then_some(parsed))
}

/// The Hosted Computer worker subsystem mode resolved once at startup.
#[derive(Debug, Clone)]
pub enum WorkerPlan {
    /// Process-local Hosted Computers (Local or Standalone without a Supervisor).
    LocalOnly,
    /// Workers explicitly disabled (`NEHA_WORKERS_DISABLED=true`) or absent on a stateless Host.
    Disabled,
    /// Worker containers managed by a configured Supervisor (`NEHA_WORKER_SUPERVISOR_URL`).
    Supervisor(Box<neha_supervisor_client::WorkerConfig>),
}

impl WorkerPlan {
    /// Parses and validates Worker environment variables once for `deployment`.
    ///
    /// When `space_resources` is false (a stateless Host that never opens
    /// Spaces), worker environment variables are skipped and [`Self::Disabled`]
    /// is returned.
    pub fn from_env(
        deployment: DeploymentMode,
        space_resources: bool,
    ) -> Result<Self, ConfigError> {
        Self::from_env_lookup(deployment, space_resources, |name| std::env::var_os(name))
    }

    /// Builds a [`WorkerPlan`] from an optional [`neha_supervisor_client::WorkerConfig`]
    /// and a disabled flag, matching the Space's Hosted Computer backend rules.
    #[must_use]
    pub fn from_parts(
        worker_config: Option<neha_supervisor_client::WorkerConfig>,
        workers_disabled: bool,
    ) -> Self {
        if let Some(config) = worker_config {
            Self::Supervisor(Box::new(config))
        } else if workers_disabled {
            Self::Disabled
        } else {
            Self::LocalOnly
        }
    }

    /// Scopes a Supervisor configuration to one hosted Space; other modes stay unchanged.
    #[must_use]
    pub fn for_space(&self, space_id: impl Into<String>, public_host: impl Into<String>) -> Self {
        match self {
            Self::LocalOnly => Self::LocalOnly,
            Self::Disabled => Self::Disabled,
            Self::Supervisor(config) => Self::Supervisor(Box::new(
                config
                    .as_ref()
                    .clone()
                    .with_space(space_id)
                    .with_public_host(public_host),
            )),
        }
    }

    /// Returns whether the Worker subsystem is explicitly disabled.
    #[must_use]
    pub fn is_disabled(&self) -> bool {
        matches!(self, Self::Disabled)
    }

    /// Returns whether a Supervisor supplies Hosted Computers.
    #[must_use]
    pub fn is_supervisor(&self) -> bool {
        matches!(self, Self::Supervisor(_))
    }

    /// Returns the Supervisor configuration when [`Self::Supervisor`] is selected.
    #[must_use]
    pub fn supervisor(&self) -> Option<&neha_supervisor_client::WorkerConfig> {
        match self {
            Self::Supervisor(config) => Some(config.as_ref()),
            Self::LocalOnly | Self::Disabled => None,
        }
    }

    /// Consumes this plan and returns the Supervisor configuration when present.
    #[must_use]
    pub fn into_supervisor(self) -> Option<neha_supervisor_client::WorkerConfig> {
        match self {
            Self::Supervisor(config) => Some(*config),
            Self::LocalOnly | Self::Disabled => None,
        }
    }

    pub(crate) fn from_env_lookup(
        deployment: DeploymentMode,
        space_resources: bool,
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ConfigError> {
        if !space_resources {
            return Ok(Self::Disabled);
        }
        let supervisor = utf8_env(&mut lookup, "NEHA_WORKER_SUPERVISOR_URL")?;
        let disabled = utf8_env(&mut lookup, "NEHA_WORKERS_DISABLED")?;
        match parse_workers_values(deployment, supervisor.as_deref(), disabled.as_deref())? {
            ParsedWorkerMode::LocalOnly => Ok(Self::LocalOnly),
            ParsedWorkerMode::Disabled => Ok(Self::Disabled),
            ParsedWorkerMode::Supervisor(url) => {
                neha_supervisor_client::WorkerConfig::from_supervisor_url_lookup(url, lookup)
                    .map(Box::new)
                    .map(Self::Supervisor)
                    .map_err(ConfigError::Invalid)
            }
        }
    }
}

/// The immutable deployment configuration parsed and validated once at process startup.
#[derive(Clone)]
pub struct DeploymentPlan {
    /// The deployment topology (`NEHA_DEPLOYMENT_MODE`).
    pub deployment: DeploymentMode,
    /// The resolved deployment policy (UX mode, addressing, security, space cap).
    pub policy: DeploymentPolicy,
    /// The trusted-proxy and Gateway authentication policy.
    pub proxy: neha_net::proxy::ProxyConfig,
    /// The deployment-wide File store.
    pub storage: Storage,
    /// The database backend and PostgreSQL pool parameters.
    pub database: DatabasePlan,
    /// The preloaded and verified deployment KEK, if configured (always `None` in Local).
    pub kek: Option<Arc<dyn kek::KekProvider>>,
    /// The Hosted Computer worker subsystem mode.
    pub workers: WorkerPlan,
    /// Whether this process runs inside the Space container image (`NEHA_CONTAINERIZED=1`).
    pub containerized: bool,
    /// How long a Cluster Space stays idle before passivation (`NEHA_PASSIVATION_IDLE_SECONDS`).
    pub passivation_idle: Duration,
    /// Optional Gateway base URL for internal wakes (`NEHA_GATEWAY_URL`).
    pub gateway_url: Option<String>,
    /// The name a new Local Space defaults to when its setup request names
    /// none. The Local deployment's host fills it with the computer's own
    /// name before start; Hosted deployments keep it `None` and ignore it.
    pub default_local_space_name: Option<String>,
    /// The custom Push Relay base URL (`https://…/api/push-relay`) a Local
    /// Space advertises in `GET /api/push`; `None` for Hosted deployments.
    pub local_push_relay_url: Option<String>,
}

impl fmt::Debug for DeploymentPlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DeploymentPlan")
            .field("deployment", &self.deployment)
            .field("policy", &self.policy)
            .field("proxy", &self.proxy)
            .field("storage", &self.storage)
            .field("database", &self.database)
            .field("kek", &self.kek.as_ref().map(|_| "<configured>"))
            .field("workers", &self.workers)
            .field("containerized", &self.containerized)
            .field("passivation_idle", &self.passivation_idle)
            .field("gateway_url", &self.gateway_url)
            .field("default_local_space_name", &self.default_local_space_name)
            .field("local_push_relay_url", &self.local_push_relay_url)
            .finish()
    }
}

impl DeploymentPlan {
    /// Parses and validates all shared deployment environment variables once.
    pub fn from_env(
        storage: Storage,
        multi_space: bool,
        domain: Option<&str>,
        space_resources: bool,
    ) -> Result<Self, ConfigError> {
        Self::from_env_lookup(storage, multi_space, domain, space_resources, |name| {
            std::env::var_os(name)
        })
    }

    /// Resolves deployment storage from `root` and parses all shared deployment
    /// environment variables once.
    pub fn from_root_env(
        root: &Path,
        multi_space: bool,
        domain: Option<&str>,
        space_resources: bool,
    ) -> Result<Self, ConfigError> {
        let storage = deployment_storage(root)?;
        Self::from_env(storage, multi_space, domain, space_resources)
    }

    pub(crate) fn from_env_lookup(
        storage: Storage,
        multi_space: bool,
        domain: Option<&str>,
        space_resources: bool,
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ConfigError> {
        let deployment = DeploymentMode::from_env_lookup(&mut lookup)?;
        let containerized = containerized_from_lookup(&mut lookup);
        let StartupResources {
            database,
            kek,
            workers,
        } = validate_startup_config_with_lookup(
            deployment,
            Some(&storage),
            space_resources,
            &mut lookup,
        )?;
        let proxy = neha_net::proxy::ProxyConfig::from_env_lookup(deployment, &mut lookup)
            .map_err(ConfigError::Invalid)?;
        let max_spaces = max_spaces_from_lookup(&mut lookup)?;
        let private_endpoints_override = private_endpoints_override_from_lookup(&mut lookup)?;
        let allow_custom_space_domains =
            env_bool(&mut lookup, "NEHA_ALLOW_CUSTOM_SPACE_DOMAINS")?.unwrap_or(false);
        let require_email_override = env_bool(&mut lookup, "NEHA_AUTH_REQUIRE_EMAIL")?;
        if deployment == DeploymentMode::Local && require_email_override.is_some() {
            return Err(ConfigError::Invalid(
                "NEHA_AUTH_REQUIRE_EMAIL belongs to a Hosted deployment; a Local deployment always uses usernames"
                    .to_owned(),
            ));
        }
        let outbound_proxy = outbound_proxy_from_lookup(&mut lookup)?;
        let outbound_allowlist = outbound_allowlist_from_lookup(&mut lookup)?;
        let policy = DeploymentPolicy::resolve(
            deployment,
            multi_space,
            domain,
            workers.is_supervisor(),
            containerized,
            max_spaces,
        )?
        .with_require_email(deployment, require_email_override)
        .with_outbound_allowlist(outbound_allowlist)
        .with_private_endpoints(private_endpoints_override)
        .with_outbound_proxy(outbound_proxy)
        .with_custom_space_domains(allow_custom_space_domains);
        // A deployment-level public Pages origin must stay outside the root
        // domain and, in multi-Space mode, the whole Space wildcard. Per-Space
        // `config.toml` origins are checked again when that Space starts.
        if let Some(origin) = PublicPagesConfig::origin_from_env_lookup(&mut lookup)? {
            let (deployment_domain, space_subdomains) = match &policy.address_mode {
                AddressMode::Subdomain { domain } => (domain.as_str(), true),
                AddressMode::SingleOrigin { .. } => (domain.unwrap_or(""), false),
            };
            PublicPagesConfig::check_origin_isolation(&origin, deployment_domain, space_subdomains)
                .map_err(ConfigError::Invalid)?;
        }
        let passivation_idle = passivation_idle_from_lookup(&mut lookup);
        let gateway_url = gateway_url_from_lookup(&mut lookup);
        let local_push_relay_url = local_push_relay_url_from_lookup(deployment, &mut lookup)?;

        Ok(Self {
            deployment,
            policy,
            proxy,
            storage,
            database,
            kek,
            workers,
            containerized,
            passivation_idle,
            gateway_url,
            default_local_space_name: None,
            local_push_relay_url,
        })
    }
}

/// Validates deployment configuration without opening a database or listener.
pub fn validate_startup_config(
    deployment: DeploymentMode,
    storage: Option<&Storage>,
) -> Result<(), ConfigError> {
    validate_startup_config_with_resources(deployment, storage, true)
}

/// Validates startup for a Hosting request plane.
///
/// A stateless Host never opens a Space, so it needs neither the Space File
/// store, its KEK, nor a Worker subsystem mode. PostgreSQL remains required.
pub fn validate_startup_config_with_resources(
    deployment: DeploymentMode,
    storage: Option<&Storage>,
    space_resources: bool,
) -> Result<(), ConfigError> {
    parse_startup_config_with_resources(deployment, storage, space_resources).map(|_| ())
}

/// Validates startup configuration against a caller-supplied environment
/// lookup, so tests can verify deployment rules without forking a process.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn validate_startup_config_with_resources_lookup(
    deployment: DeploymentMode,
    storage: Option<&Storage>,
    space_resources: bool,
    lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<(), ConfigError> {
    validate_startup_config_with_lookup(deployment, storage, space_resources, lookup).map(|_| ())
}

pub(crate) struct StartupResources {
    pub(crate) database: DatabasePlan,
    pub(crate) kek: Option<Arc<dyn kek::KekProvider>>,
    pub(crate) workers: WorkerPlan,
}

pub(crate) fn parse_startup_config_with_resources(
    deployment: DeploymentMode,
    storage: Option<&Storage>,
    space_resources: bool,
) -> Result<StartupResources, ConfigError> {
    validate_startup_config_with_lookup(deployment, storage, space_resources, |name| {
        std::env::var_os(name)
    })
}

fn validate_startup_config_with_lookup(
    deployment: DeploymentMode,
    storage: Option<&Storage>,
    space_resources: bool,
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<StartupResources, ConfigError> {
    let database = DatabasePlan::from_env_lookup(deployment, &mut lookup)?;
    if deployment.is_cluster() && space_resources {
        validate_cluster_storage_only(storage)?;
    }
    let kek = load_kek_with_lookup(deployment, space_resources, &mut lookup)?;
    let workers = WorkerPlan::from_env_lookup(deployment, space_resources, &mut lookup)?;
    Ok(StartupResources {
        database,
        kek,
        workers,
    })
}

enum ParsedWorkerMode {
    LocalOnly,
    Disabled,
    Supervisor(String),
}

/// Parses and validates Worker settings, requiring an explicit mode only in Cluster.
fn parse_workers_values(
    deployment: DeploymentMode,
    supervisor: Option<&str>,
    disabled_value: Option<&str>,
) -> Result<ParsedWorkerMode, ConfigError> {
    let supervisor = supervisor.map(str::trim).filter(|value| !value.is_empty());
    let disabled = match disabled_value.map(str::trim) {
        Some(value) if value.eq_ignore_ascii_case("true") => true,
        Some(value) if value.eq_ignore_ascii_case("false") => false,
        Some(_) => {
            return Err(ConfigError::Invalid(
                "NEHA_WORKERS_DISABLED must be \"true\" or \"false\"".to_owned(),
            ));
        }
        None => false,
    };
    if supervisor.is_some() && disabled {
        return Err(ConfigError::Invalid(
            "NEHA_WORKER_SUPERVISOR_URL and NEHA_WORKERS_DISABLED=true are mutually exclusive"
                .to_owned(),
        ));
    }
    if deployment.is_cluster() && supervisor.is_none() && !disabled {
        return Err(ConfigError::Invalid(
            "a Cluster deployment requires NEHA_WORKER_SUPERVISOR_URL or NEHA_WORKERS_DISABLED=true"
                .to_owned(),
        ));
    }
    if let Some(supervisor) = supervisor {
        let parsed = reqwest::Url::parse(supervisor).map_err(|_| {
            ConfigError::Invalid(
                "NEHA_WORKER_SUPERVISOR_URL must be an http or https URL".to_owned(),
            )
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(ConfigError::Invalid(
                "NEHA_WORKER_SUPERVISOR_URL must be an http or https URL".to_owned(),
            ));
        }
        return Ok(ParsedWorkerMode::Supervisor(
            supervisor.trim_end_matches('/').to_owned(),
        ));
    }
    if disabled {
        Ok(ParsedWorkerMode::Disabled)
    } else {
        Ok(ParsedWorkerMode::LocalOnly)
    }
}

#[cfg(test)]
fn validate_workers_values(
    deployment: DeploymentMode,
    supervisor: Option<&str>,
    disabled_value: Option<&str>,
) -> Result<(), ConfigError> {
    parse_workers_values(deployment, supervisor, disabled_value).map(|_| ())
}

fn validate_cluster_storage_only(storage: Option<&Storage>) -> Result<(), ConfigError> {
    if !matches!(storage, Some(Storage::S3(_))) {
        return Err(ConfigError::Invalid(
            "a Cluster deployment requires an S3 File store".to_owned(),
        ));
    }
    Ok(())
}

/// Validates Cluster storage and key-encryption prerequisites before startup.
pub fn validate_cluster_storage(storage: Option<&Storage>) -> Result<(), ConfigError> {
    validate_cluster_storage_only(storage)?;
    load_and_verify_kek(DeploymentMode::Cluster, |name| std::env::var_os(name)).map(|_| ())
}

/// Loads and verifies a configured KEK once according to topology and role.
fn load_kek_with_lookup(
    deployment: DeploymentMode,
    space_resources: bool,
    lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<Arc<dyn kek::KekProvider>>, ConfigError> {
    match deployment {
        DeploymentMode::Local => Ok(None),
        DeploymentMode::Standalone => load_and_verify_kek(deployment, lookup),
        DeploymentMode::Cluster => {
            if space_resources {
                load_and_verify_kek(deployment, lookup)
            } else {
                Ok(None)
            }
        }
    }
}

/// Loads and verifies a configured KEK before a listener or database opens.
fn load_and_verify_kek(
    deployment: DeploymentMode,
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<Arc<dyn kek::KekProvider>>, ConfigError> {
    let allow_sqlite_cluster = sqlite_cluster_test_hatch(&mut lookup);
    match kek::from_env_lookup(lookup) {
        Ok(Some(provider)) => {
            provider
                .load()
                .map_err(|error| ConfigError::Invalid(error.to_string()))?;
            Ok(Some(provider))
        }
        Ok(None) if deployment.is_cluster() && !allow_sqlite_cluster => Err(ConfigError::Invalid(
            "a Cluster deployment requires NEHA_KEK or NEHA_KEK_FILE".to_owned(),
        )),
        Ok(None) => Ok(None),
        Err(error) => Err(ConfigError::Invalid(error.to_string())),
    }
}

/// Lets in-process Cluster policy tests keep using their SQLite fixture. A
/// production build does not compile this hatch.
fn sqlite_cluster_test_hatch(lookup: &mut impl FnMut(&str) -> Option<std::ffi::OsString>) -> bool {
    cfg!(any(test, feature = "test-support"))
        && lookup("NEHA_TEST_ALLOW_SQLITE_CLUSTER")
            .and_then(|value| value.into_string().ok())
            .is_some_and(|value| value == "1")
}

/// What the Space does with the scripts a skill carries.
#[derive(Clone, Copy, Debug, Default)]
pub struct SkillsConfig {
    /// Whether the Space treats skills as instructions only, so the scripts of
    /// a skill never reach a Computer.
    pub instructions_only: bool,
}

impl Config {
    /// Reads the deployment's Workspace archive policy from the environment.
    ///
    /// This is the single getter a Space startup or the archive state machine
    /// needs: `NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS` and `NEHA_WORKER_ALWAYS_ON`
    /// are deployment settings, not `config.toml` sections.
    pub fn workspace_archive_policy() -> Result<WorkspaceArchivePolicy, ConfigError> {
        workspace_archive_policy_from_env()
    }

    /// Reads the deployment's bounded `events` retention policy from
    /// `NEHA_EVENT_RETENTION_DAYS`.
    pub fn event_retention_policy() -> Result<EventRetentionPolicy, ConfigError> {
        event_retention_policy_from_env()
    }

    /// Reads `<home>/config.toml`; deployment storage values override its
    /// `[storage]` section, and an absent file uses the defaults.
    pub fn load(home: &Home) -> Result<Self, ConfigError> {
        Self::load_with_storage(home, None)
    }

    /// Reads the Space configuration with an explicit deployment store.
    ///
    /// An explicit store skips the file's storage validation. With `None`,
    /// `NEHA_STORAGE_*` values take precedence over the file's `[storage]`
    /// section, which takes precedence over the local default.
    pub fn load_with_storage(home: &Home, storage: Option<Storage>) -> Result<Self, ConfigError> {
        Self::load_with_storage_at(home.root(), storage)
    }

    /// Reads a Space configuration from an existing root without creating or
    /// preparing it. Hosting uses this to validate a cold public Page Host
    /// before it opens the Space.
    pub fn load_with_storage_at(
        root: &Path,
        storage: Option<Storage>,
    ) -> Result<Self, ConfigError> {
        let env_pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> =
            std::env::vars_os().collect();
        let strict_unknown = strict_unknown_flags_from_env(|name| std::env::var_os(name));
        Self::load_with_storage_at_env(
            root,
            storage,
            storage_from_env,
            |name: &str| std::env::var_os(name),
            env_pairs,
            strict_unknown,
        )
    }

    #[cfg(test)]
    fn load_with_storage_lookup(
        home: &Home,
        storage: Option<Storage>,
        from_env: impl FnOnce() -> Result<Option<Storage>, ConfigError>,
        env: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ConfigError> {
        Self::load_with_storage_at_lookup(home.root(), storage, from_env, env)
    }

    #[cfg(test)]
    fn load_with_storage_at_lookup(
        root: &Path,
        storage: Option<Storage>,
        from_env: impl FnOnce() -> Result<Option<Storage>, ConfigError>,
        mut env: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ConfigError> {
        // Keep test lookups isolated from the developer's process environment:
        // collect only the known flag env keys from the injected closure.
        let mut env_pairs = Vec::new();
        if let Some(value) = env("NEHA_FEATURES") {
            env_pairs.push((std::ffi::OsString::from("NEHA_FEATURES"), value));
        }
        Self::load_with_storage_at_env(root, storage, from_env, env, env_pairs, true)
    }

    fn load_with_storage_at_env(
        root: &Path,
        storage: Option<Storage>,
        from_env: impl FnOnce() -> Result<Option<Storage>, ConfigError>,
        mut env: impl FnMut(&str) -> Option<std::ffi::OsString>,
        env_pairs: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
        strict_unknown: bool,
    ) -> Result<Self, ConfigError> {
        let path = root.join(CONFIG_FILE);
        let document: Document = match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).map_err(|source| parse_failure(&path, &text, source))?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Document::default(),
            Err(source) => return Err(ConfigError::Read { path, source }),
        };
        let public_pages_env = PublicPagesSettings::from_env_lookup(&mut env)?;
        let allowed_mcp_domains_env = allowed_mcp_domains_from_lookup(&mut env)?;
        let ceilings = space_limit_ceilings_from_lookup(&mut env)?;
        let file_features = document.features.into_ruleset(strict_unknown)?;
        let env_features = features_from_env_entries(env_pairs, strict_unknown)?;
        let features = file_features.merge_over(&env_features);

        let storage = match storage {
            Some(storage) => storage,
            None => match from_env()? {
                Some(storage) => storage,
                None => document.storage.into_storage()?,
            },
        };

        let limits = document
            .limits
            .into_limits(max_space_file_bytes_from_lookup(&mut env)?)?;
        warn_when_baseline_exceeds_ceilings(&limits, &ceilings);
        Ok(Self {
            storage,
            catalog: document.catalog.into_catalog()?,
            skills: SkillsConfig {
                instructions_only: document.skills.instructions_only.unwrap_or(false),
            },
            plugins: document.plugins.into_plugins()?,
            approvals: document.approvals.into_approvals()?,
            limits,
            ceilings,
            mcp: document.mcp.into_mcp(allowed_mcp_domains_env)?,
            public_pages: document.public_pages.resolve(public_pages_env)?,
            features,
        })
    }

    /// Returns the values the running Space keeps after startup.
    #[must_use]
    pub fn runtime(&self, policy: DeploymentPolicy) -> SpaceConfig {
        SpaceConfig {
            policy,
            skills: self.skills,
            plugins: self.plugins.clone(),
            approvals: self.approvals.clone(),
            limits: self.limits,
            ceilings: self.ceilings,
            mcp: self.mcp.clone(),
            public_pages: self.public_pages.clone(),
            features: self.features.clone(),
        }
    }
}

/// Reads the deployment-wide `NEHA_STORAGE_*` values.
///
/// Any set value selects S3 and requires a bucket, region, and endpoint. No
/// values leave the storage choice to the Space or host configuration file.
pub fn storage_from_env() -> Result<Option<Storage>, ConfigError> {
    StorageSettings::from_env_lookup(|name| storage_env_value(name, std::env::var(name)))
}

/// Reads one environment value, naming a value that is not valid UTF-8.
///
/// A non-UTF-8 value is set configuration that cannot be used. Folding it into
/// "not present" would silently fall back to the local store.
fn storage_env_value(
    name: &str,
    value: Result<String, std::env::VarError>,
) -> Result<Option<String>, ConfigError> {
    match value {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(ConfigError::Invalid(format!("{name} must be valid UTF-8")))
        }
    }
}

/// Reads the optional `<root>/host/config.toml` deployment document.
///
/// An absent file returns `None`. The file holds deployment-wide sections
/// only, so it is strict about keys.
fn host_config_document(root: &Path) -> Result<Option<HostConfigDocument>, ConfigError> {
    let path = root.join("host").join(CONFIG_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|source| parse_failure(&path, &text, source))
}

/// Reads the optional `<root>/host/config.toml` deployment store.
///
/// An absent file returns `None`; a present file without a `[storage]` section
/// selects the local store.
pub fn host_config_storage(root: &Path) -> Result<Option<Storage>, ConfigError> {
    let Some(document) = host_config_document(root)? else {
        return Ok(None);
    };

    Ok(Some(document.storage.unwrap_or_default().into_storage()?))
}

/// Resolves the deployment-wide File store for a multi-Space root.
///
/// Deployment environment values win over `<root>/host/config.toml`, which
/// wins over the legacy Cluster `<root>/config.toml` storage section. With no
/// configured store, the deployment uses one local directory per Space.
pub fn deployment_storage(root: &Path) -> Result<Storage, ConfigError> {
    deployment_storage_lookup(root, storage_from_env)
}

fn deployment_storage_lookup(
    root: &Path,
    from_env: impl FnOnce() -> Result<Option<Storage>, ConfigError>,
) -> Result<Storage, ConfigError> {
    if let Some(storage) = from_env()? {
        return Ok(storage);
    }
    if let Some(storage) = host_config_storage(root)? {
        return Ok(storage);
    }
    if let Some(storage) = root_config_storage(root)? {
        return Ok(storage);
    }

    Ok(Storage::Local)
}

/// Reads the optional legacy root `<root>/config.toml` document.
///
/// A Cluster deployment may keep deployment-wide sections here. Other
/// top-level sections belong to the hosted Spaces and are ignored here.
fn root_config_document(root: &Path) -> Result<Option<RootConfigDocument>, ConfigError> {
    let path = root.join(CONFIG_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(ConfigError::Read { path, source }),
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|source| parse_failure(&path, &text, source))
}

/// Reads only the storage section of the legacy root configuration.
///
/// Other top-level sections in the root file do not select the deployment
/// store; each hosted Space reads its own `<home>/config.toml` for them.
fn root_config_storage(root: &Path) -> Result<Option<Storage>, ConfigError> {
    let Some(document) = root_config_document(root)? else {
        return Ok(None);
    };

    Ok(Some(document.storage.into_storage()?))
}

/// Reads the deployment-wide sign-in configuration.
///
/// The `[auth]` section of `<root>/host/config.toml` wins. A host file without
/// that section falls back to `<root>/config.toml`, and neither file declaring
/// one keeps the default: password sign-in with no external provider.
pub fn deployment_auth(root: &Path) -> Result<AuthConfig, ConfigError> {
    deployment_auth_lookup_with(root, |name| storage_env_value(name, std::env::var(name)))
}

fn deployment_auth_lookup_with(
    root: &Path,
    from_env: impl Fn(&str) -> Result<Option<String>, ConfigError>,
) -> Result<AuthConfig, ConfigError> {
    let mut auth =
        if let Some(auth) = host_config_document(root)?.and_then(|document| document.auth) {
            auth.into_auth(&from_env)?
        } else if let Some(auth) = root_config_document(root)?.and_then(|document| document.auth) {
            auth.into_auth(&from_env)?
        } else {
            AuthConfig::default()
        };
    if let Some(value) = parse_env_bool_from_lookup(&from_env, "NEHA_AUTH_REQUIRE_EMAIL")? {
        auth.require_email = Some(value);
    }
    if let Some(value) = parse_env_bool_from_lookup(&from_env, "NEHA_INITIAL_CREDIT_INVITED_ONLY")?
    {
        auth.initial_credit_invited_only = value;
    }

    Ok(auth)
}

fn parse_env_bool_from_lookup(
    from_env: &impl Fn(&str) -> Result<Option<String>, ConfigError>,
    name: &str,
) -> Result<Option<bool>, ConfigError> {
    let Some(raw) = from_env(name)? else {
        return Ok(None);
    };
    parse_env_bool_str(name, &raw)
}

/// Reads the deployment-wide plugin seed for one deployment root.
///
/// # Errors
///
/// Returns a configuration error when a `[plugins]` or `[[mcp.oauth_clients]]`
/// value is malformed, duplicated, or names an unset secret environment
/// variable.
pub fn deployment_plugin_seed(root: &Path) -> Result<DeploymentPluginSeed, ConfigError> {
    deployment_plugin_seed_with_lookup(root, |name| std::env::var_os(name))
}

pub(crate) fn deployment_plugin_seed_with_lookup(
    root: &Path,
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<DeploymentPluginSeed, ConfigError> {
    let host = host_config_document(root)?;
    let legacy = root_config_document(root)?;
    let (host_plugins, host_mcp) = match host {
        Some(document) => (document.plugins, document.mcp),
        None => (None, None),
    };
    let (legacy_plugins, legacy_mcp) = match legacy {
        Some(document) => (document.plugins, document.mcp),
        None => (None, None),
    };
    let plugins = match host_plugins.or(legacy_plugins) {
        Some(settings) => settings.into_plugins()?,
        None => PluginsConfig::default(),
    };
    let env_allowed_domains = allowed_mcp_domains_from_lookup(&mut lookup)?;
    // Resolve `allowed_domains` independently from `oauth_clients` so setting
    // `[[mcp.oauth_clients]]` in `host/config.toml` does not silently mask
    // `[mcp] allowed_domains` in `<root>/config.toml`, while validating any
    // file-configured list.
    let host_domains = host_mcp
        .as_ref()
        .and_then(|settings| settings.allowed_domains.clone())
        .map(validate_allowed_mcp_domains)
        .transpose()?;
    let legacy_domains = legacy_mcp
        .as_ref()
        .and_then(|settings| settings.allowed_domains.clone())
        .map(validate_allowed_mcp_domains)
        .transpose()?;
    let allowed_mcp_domains = env_allowed_domains
        .or(host_domains)
        .or(legacy_domains)
        .unwrap_or_default();
    let oauth_clients = match host_mcp.or(legacy_mcp) {
        Some(settings) => settings.into_mcp(None)?.oauth_clients,
        None => Vec::new(),
    };
    Ok(DeploymentPluginSeed {
        plugins,
        oauth_clients,
        allowed_mcp_domains,
    })
}

/// Reads the deployment-wide feature flag seed for one deployment root.
///
/// Precedence from lowest to highest:
/// `<root>/config.toml` `[features]` < `<root>/host/config.toml` `[features]`
/// < `NEHA_FEATURES` < `NEHA_FEATURE_<KEY>`.
///
/// # Errors
///
/// Returns a configuration error when a flag value is malformed, conflicting,
/// non-UTF-8, or (in `development` / `test` mode) names an unknown flag key.
pub fn deployment_feature_seed(root: &Path) -> Result<neha::flags::FlagRuleSet, ConfigError> {
    let env_pairs: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
    let strict_unknown = strict_unknown_flags_from_env(|name| std::env::var_os(name));
    deployment_feature_seed_with_env(root, env_pairs, strict_unknown)
}

pub(crate) fn deployment_feature_seed_with_env(
    root: &Path,
    env_pairs: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    strict_unknown: bool,
) -> Result<neha::flags::FlagRuleSet, ConfigError> {
    let legacy = root_config_document(root)?;
    let host = host_config_document(root)?;
    let legacy_rules = match legacy.and_then(|document| document.features) {
        Some(settings) => settings.into_ruleset(strict_unknown)?,
        None => neha::flags::FlagRuleSet::new(),
    };
    let host_rules = match host.and_then(|document| document.features) {
        Some(settings) => settings.into_ruleset(strict_unknown)?,
        None => neha::flags::FlagRuleSet::new(),
    };
    let env_rules = features_from_env_entries(env_pairs, strict_unknown)?;
    Ok(legacy_rules.merge_over(&host_rules).merge_over(&env_rules))
}

/// Returns whether unknown feature flag keys should fail startup rather than
/// logging a warning and continuing.
///
/// Production and staging tolerate retired keys so upgrading a Deployment does
/// not fail when an older `config.toml` still names a graduated flag.
fn strict_unknown_flags_from_env(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> bool {
    match lookup("NEHA_ENV")
        .and_then(|value| value.into_string().ok())
        .map(|value| value.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("development" | "test") => true,
        Some("production" | "staging") => false,
        _ => false,
    }
}

/// Parses feature flag overrides from an injected list of environment entries.
pub(crate) fn features_from_env_entries(
    entries: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    strict_unknown: bool,
) -> Result<neha::flags::FlagRuleSet, ConfigError> {
    use neha::flags::{FeatureFlag, FlagRule, FlagRuleSet, is_valid_flag_key};

    let mut list_value: Option<String> = None;
    let mut single_entries: Vec<(String, String)> = Vec::new();

    for (raw_key, raw_value) in entries {
        let Some(key_str) = raw_key.to_str() else {
            if raw_key.as_encoded_bytes().starts_with(b"NEHA_FEATURE_") {
                return Err(ConfigError::Invalid(
                    "NEHA_FEATURE_* variable name must be valid UTF-8".to_owned(),
                ));
            }
            continue;
        };
        if key_str == "NEHA_FEATURES" {
            let value = raw_value.into_string().map_err(|_| {
                ConfigError::Invalid("NEHA_FEATURES must be valid UTF-8".to_owned())
            })?;
            list_value = Some(value);
            continue;
        }
        if let Some(suffix) = key_str.strip_prefix("NEHA_FEATURE_") {
            if suffix.is_empty() {
                return Err(ConfigError::Invalid(
                    "NEHA_FEATURE_ must name a feature flag key".to_owned(),
                ));
            }
            let value = raw_value
                .into_string()
                .map_err(|_| ConfigError::Invalid(format!("{key_str} must be valid UTF-8")))?;
            single_entries.push((suffix.to_ascii_lowercase(), value));
            continue;
        }
    }

    let mut list_rules = FlagRuleSet::new();
    if let Some(raw_list) = list_value {
        let trimmed = raw_list.trim();
        if !trimmed.is_empty() {
            let mut seen = std::collections::BTreeMap::<String, FlagRule>::new();
            for token in trimmed.split(',') {
                let item = token.trim();
                if item.is_empty() {
                    return Err(ConfigError::Invalid(
                        "NEHA_FEATURES must not contain empty entries".to_owned(),
                    ));
                }
                let (key, rule) = if let Some(rest) = item.strip_prefix('!') {
                    (rest, FlagRule::ForceOff)
                } else {
                    (item, FlagRule::DefaultOn)
                };
                if !is_valid_flag_key(key) {
                    return Err(ConfigError::Invalid(format!(
                        "NEHA_FEATURES entry `{item}` is not a valid snake_case flag key"
                    )));
                }
                if let Some(&prev) = seen.get(key)
                    && prev != rule
                {
                    return Err(ConfigError::Invalid(format!(
                        "NEHA_FEATURES sets conflicting rules for `{key}`"
                    )));
                }
                seen.insert(key.to_owned(), rule);
                match FeatureFlag::parse_key(key) {
                    Some(flag) => list_rules.set(flag, rule),
                    None => handle_unknown_flag(key, "env", strict_unknown)?,
                }
            }
        }
    }

    let mut single_rules = FlagRuleSet::new();
    let mut seen_single = std::collections::BTreeMap::<String, FlagRule>::new();
    for (key, value) in single_entries {
        if !is_valid_flag_key(&key) {
            return Err(ConfigError::Invalid(format!(
                "NEHA_FEATURE_{} is not a valid snake_case flag key",
                key.to_ascii_uppercase()
            )));
        }
        let rule = FlagRule::parse_str(&value).map_err(|reason| {
            ConfigError::Invalid(format!(
                "NEHA_FEATURE_{} {reason}",
                key.to_ascii_uppercase()
            ))
        })?;
        if let Some(&prev) = seen_single.get(&key)
            && prev != rule
        {
            return Err(ConfigError::Invalid(format!(
                "NEHA_FEATURE_{} sets conflicting rules for `{key}`",
                key.to_ascii_uppercase()
            )));
        }
        seen_single.insert(key.clone(), rule);
        match FeatureFlag::parse_key(&key) {
            Some(flag) => single_rules.set(flag, rule),
            None => handle_unknown_flag(&key, "env", strict_unknown)?,
        }
    }

    Ok(list_rules.merge_over(&single_rules))
}

fn handle_unknown_flag(
    key: &str,
    source: &'static str,
    strict_unknown: bool,
) -> Result<(), ConfigError> {
    if strict_unknown {
        return Err(ConfigError::Invalid(format!(
            "unknown feature flag `{key}` in {source}"
        )));
    }
    tracing::warn!(
        target: "neha::space",
        event = "config.flag.unknown",
        flag_key = %neha_telemetry::diagnostics::sanitize_value(key),
        source = source,
        "ignoring unknown or retired feature flag"
    );
    Ok(())
}

/// One value under `[features]` in `config.toml`: either a boolean or a rule
/// string (`"on"`, `"off"`, `"force_off"`, `"inherit"`).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum FeatureSettingValue {
    Bool(bool),
    Text(String),
}

/// The `[features]` section of `config.toml`.
#[derive(Debug, Default, Deserialize)]
#[serde(transparent)]
struct FeaturesSettings(std::collections::BTreeMap<String, FeatureSettingValue>);

impl FeaturesSettings {
    fn into_ruleset(self, strict_unknown: bool) -> Result<neha::flags::FlagRuleSet, ConfigError> {
        use neha::flags::{FeatureFlag, FlagRule, FlagRuleSet, is_valid_flag_key};

        let mut rules = FlagRuleSet::new();
        for (key, value) in self.0 {
            if !is_valid_flag_key(&key) {
                return Err(ConfigError::Invalid(format!(
                    "features.{key} is not a valid snake_case flag key"
                )));
            }
            let rule = match value {
                FeatureSettingValue::Bool(true) => FlagRule::DefaultOn,
                FeatureSettingValue::Bool(false) => FlagRule::DefaultOff,
                FeatureSettingValue::Text(text) => FlagRule::parse_str(&text)
                    .map_err(|reason| ConfigError::Invalid(format!("features.{key} {reason}")))?,
            };
            match FeatureFlag::parse_key(&key) {
                Some(flag) => rules.set(flag, rule),
                None => handle_unknown_flag(&key, "toml", strict_unknown)?,
            }
        }
        Ok(rules)
    }
}

/// The parsed `config.toml`; an absent section is that section's default.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(default)]
    storage: StorageSettings,
    #[serde(default)]
    catalog: CatalogSettings,
    #[serde(default)]
    skills: SkillsSettings,
    #[serde(default)]
    plugins: PluginsSettings,
    #[serde(default)]
    approvals: ApprovalsSettings,
    #[serde(default)]
    limits: LimitsSettings,
    #[serde(default)]
    mcp: McpSettings,
    #[serde(default)]
    public_pages: PublicPagesSettings,
    #[serde(default)]
    features: FeaturesSettings,
    /// Parsed so a Cluster deployment can keep its deployment-wide `[auth]`
    /// section in the root `config.toml` it copies into every Space home; a
    /// Space itself never reads sign-in configuration.
    #[serde(default)]
    #[allow(dead_code)]
    auth: Option<AuthSettings>,
}

/// The `[mcp]` section.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpSettings {
    #[serde(default)]
    oauth_clients: Vec<OAuthClientSettings>,
    #[serde(default)]
    allowed_domains: Option<Vec<String>>,
}

/// Reads optional comma-separated `NEHA_ALLOWED_MCP_DOMAINS` from the environment.
///
/// Unset falls back to `config.toml`; an explicit empty value (`""`) overrides
/// the file to unrestricted (`Some(vec![])`), while malformed empty comma
/// segments (for example `",,,"`) return a configuration error.
fn allowed_mcp_domains_from_lookup(
    lookup: &mut impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<Vec<String>>, ConfigError> {
    let Some(value) = utf8_env(lookup, "NEHA_ALLOWED_MCP_DOMAINS")? else {
        return Ok(None);
    };
    if value.trim().is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut entries = Vec::new();
    for segment in value.split(',') {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::Invalid(
                "NEHA_ALLOWED_MCP_DOMAINS must not contain empty entries".to_owned(),
            ));
        }
        entries.push(trimmed.to_owned());
    }
    validate_allowed_mcp_domains(entries).map(Some)
}

/// One `[[mcp.oauth_clients]]` entry.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct OAuthClientSettings {
    url: String,
    client_id: String,
    client_secret_env: Option<String>,
    auth_method: Option<OAuthTokenAuthMethod>,
    scopes: Option<String>,
    send_resource: Option<bool>,
}

impl McpSettings {
    /// Resolves the deployment's OAuth clients and optional domain allowlist,
    /// reading each client secret from the environment variable the entry names.
    fn into_mcp(self, env_allowed_domains: Option<Vec<String>>) -> Result<McpConfig, ConfigError> {
        if self.oauth_clients.len() > MAX_OAUTH_CLIENTS {
            return Err(ConfigError::Invalid(format!(
                "mcp.oauth_clients names at most {MAX_OAUTH_CLIENTS} clients"
            )));
        }
        let mut clients = Vec::with_capacity(self.oauth_clients.len());
        let mut seen = std::collections::HashSet::with_capacity(self.oauth_clients.len());
        for (index, entry) in self.oauth_clients.into_iter().enumerate() {
            let client_secret = match entry.client_secret_env.as_deref() {
                Some(name) => {
                    let value = std::env::var(name).map_err(|_| {
                        ConfigError::Invalid(format!(
                            "mcp.oauth_clients[{index}].client_secret_env names `{name}`, which is not set"
                        ))
                    })?;
                    Some(value)
                }
                None => None,
            };
            let auth_method = match entry.auth_method {
                Some(method) => method,
                None if client_secret.is_some() => OAuthTokenAuthMethod::ClientSecretBasic,
                None => OAuthTokenAuthMethod::None,
            };
            let client = OAuthClientConfig {
                url: entry.url,
                client_id: entry.client_id,
                client_secret,
                auth_method,
                scopes: entry.scopes,
                send_resource: entry.send_resource.unwrap_or(true),
            }
            .validated()
            .map_err(|error| match error {
                ConfigError::Invalid(message) => {
                    ConfigError::Invalid(format!("mcp.oauth_clients[{index}]: {message}"))
                }
                other => other,
            })?;
            if !seen.insert(client.url.clone()) {
                return Err(ConfigError::Invalid(format!(
                    "mcp.oauth_clients names `{}` more than once",
                    client.url
                )));
            }
            clients.push(client);
        }

        let allowed_domains = match env_allowed_domains {
            Some(domains) => domains,
            None => validate_allowed_mcp_domains(self.allowed_domains.unwrap_or_default())?,
        };

        Ok(McpConfig {
            oauth_clients: clients,
            allowed_domains,
        })
    }
}

/// The `[auth]` section.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthSettings {
    #[serde(default)]
    password_login: Option<bool>,
    #[serde(default)]
    require_email: Option<bool>,
    #[serde(default)]
    initial_credit_invited_only: Option<bool>,
    #[serde(default)]
    providers: Vec<ExternalProviderSettings>,
}

/// One `[[auth.providers]]` entry.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExternalProviderSettings {
    id: String,
    kind: ExternalProviderKind,
    display_name: Option<String>,
    client_id: String,
    client_secret_env: Option<String>,
    issuer: Option<String>,
    tenant: Option<String>,
    scopes: Option<Vec<String>>,
    #[serde(default)]
    allowed_email_domains: Vec<String>,
    allow_sign_up: Option<bool>,
    #[serde(default)]
    trust_unverified_email: bool,
    #[serde(default)]
    require_email: Option<bool>,
}

impl AuthSettings {
    /// Resolves the deployment's sign-in configuration, reading each secret
    /// from the environment variable the entry names.
    fn into_auth(
        self,
        from_env: impl Fn(&str) -> Result<Option<String>, ConfigError>,
    ) -> Result<AuthConfig, ConfigError> {
        let password_login = self.password_login.unwrap_or(true);
        if !password_login && self.providers.is_empty() {
            return Err(ConfigError::Invalid(
                "auth.password_login is false, so at least one auth.providers entry is required"
                    .to_owned(),
            ));
        }
        let mut providers = Vec::with_capacity(self.providers.len());
        let mut ids = std::collections::HashSet::with_capacity(self.providers.len());
        for (index, entry) in self.providers.into_iter().enumerate() {
            let provider = entry.into_provider(index, &from_env)?;
            if !ids.insert(provider.id.clone()) {
                return Err(ConfigError::Invalid(format!(
                    "auth.providers names `{}` more than once",
                    provider.id
                )));
            }
            providers.push(provider);
        }

        Ok(AuthConfig {
            password_login,
            require_email: self.require_email,
            initial_credit_invited_only: self.initial_credit_invited_only.unwrap_or(false),
            providers,
        })
    }
}

impl ExternalProviderSettings {
    fn into_provider(
        self,
        index: usize,
        from_env: &impl Fn(&str) -> Result<Option<String>, ConfigError>,
    ) -> Result<ExternalProvider, ConfigError> {
        let id = self.id.trim().to_owned();
        if !valid_provider_id(&id) {
            return Err(ConfigError::Invalid(format!(
                "auth.providers[{index}].id is 1 to 32 characters of lowercase letters, digits, or hyphens"
            )));
        }
        let kind = self.kind;
        let display_name = provider_display_name(index, kind, self.display_name)?;
        let issuer = provider_issuer(index, kind, self.issuer)?;
        let tenant = provider_tenant(index, kind, self.tenant)?;
        let trust_unverified_email = provider_trust_unverified_email(
            index,
            kind,
            tenant.as_deref(),
            self.trust_unverified_email,
        )?;
        let client_id = self.client_id.trim().to_owned();
        if client_id.is_empty() || client_id.chars().any(char::is_control) {
            return Err(ConfigError::Invalid(format!(
                "auth.providers[{index}].client_id is a non-empty value without control characters"
            )));
        }
        let client_secret = provider_secret(index, self.client_secret_env.as_deref(), from_env)?;
        let scopes = provider_scopes(index, kind, self.scopes)?;
        let allowed_email_domains = provider_email_domains(index, &self.allowed_email_domains)?;
        if !allowed_email_domains.is_empty() && self.require_email == Some(false) {
            return Err(ConfigError::Invalid(format!(
                "auth.providers[{index}].require_email cannot be false when allowed_email_domains is set"
            )));
        }

        Ok(ExternalProvider {
            id,
            kind,
            display_name,
            client_id,
            client_secret,
            issuer,
            tenant,
            scopes,
            allowed_email_domains,
            allow_sign_up: self.allow_sign_up,
            trust_unverified_email,
            require_email: self.require_email,
        })
    }
}

/// Returns the display name, defaulting a preset to its brand.
fn provider_display_name(
    index: usize,
    kind: ExternalProviderKind,
    display_name: Option<String>,
) -> Result<String, ConfigError> {
    let Some(display_name) = display_name else {
        return match kind {
            ExternalProviderKind::Google => Ok("Google".to_owned()),
            ExternalProviderKind::GitHub => Ok("GitHub".to_owned()),
            ExternalProviderKind::Microsoft => Ok("Microsoft".to_owned()),
            ExternalProviderKind::Oidc => Err(ConfigError::Invalid(format!(
                "auth.providers[{index}].display_name is required when kind = \"oidc\""
            ))),
        };
    };
    let display_name = display_name.trim();
    if !(1..=64).contains(&display_name.chars().count())
        || display_name.chars().any(char::is_control)
    {
        return Err(ConfigError::Invalid(format!(
            "auth.providers[{index}].display_name is 1 to 64 characters without control characters"
        )));
    }

    Ok(display_name.to_owned())
}

/// Returns the issuer, which only an OpenID Connect provider carries.
fn provider_issuer(
    index: usize,
    kind: ExternalProviderKind,
    issuer: Option<String>,
) -> Result<Option<String>, ConfigError> {
    if kind != ExternalProviderKind::Oidc {
        return match issuer {
            None => Ok(None),
            Some(_) => Err(ConfigError::Invalid(format!(
                "auth.providers[{index}].issuer is only allowed when kind = \"oidc\""
            ))),
        };
    }
    let Some(issuer) = issuer else {
        return Err(ConfigError::Invalid(format!(
            "auth.providers[{index}].issuer is required when kind = \"oidc\""
        )));
    };
    let issuer = issuer.trim().to_owned();
    if !valid_issuer(&issuer) {
        return Err(ConfigError::Invalid(format!(
            "auth.providers[{index}].issuer is an https address, or http on a loopback address, without a query, fragment, or credentials"
        )));
    }

    Ok(Some(issuer))
}

/// Returns the Microsoft tenant, which only an Entra ID provider carries.
///
/// The tenant is normalized to lowercase because the tenant GUID names the
/// `/v2.0` issuer exactly as Microsoft writes it, so an Operator copying a GUID
/// from the portal does not have to match its case.
fn provider_tenant(
    index: usize,
    kind: ExternalProviderKind,
    tenant: Option<String>,
) -> Result<Option<String>, ConfigError> {
    if kind != ExternalProviderKind::Microsoft {
        return match tenant {
            None => Ok(None),
            Some(_) => Err(ConfigError::Invalid(format!(
                "auth.providers[{index}].tenant is only allowed when kind = \"microsoft\""
            ))),
        };
    }
    let tenant = tenant
        .as_deref()
        .map(str::trim)
        .filter(|tenant| !tenant.is_empty())
        .unwrap_or("common")
        .to_ascii_lowercase();
    if !valid_tenant(&tenant) {
        return Err(ConfigError::Invalid(format!(
            "auth.providers[{index}].tenant is `common`, `organizations`, `consumers`, or the tenant's GUID; Entra ID signs every token with the tenant ID, so use the Azure Tenant ID instead of a domain name"
        )));
    }

    Ok(Some(tenant))
}

/// Returns whether one provider may trust an email the provider left unverified.
///
/// An identity without a verified email may only be trusted where the Operator
/// said so. A custom OpenID Connect provider may assert the address verified
/// itself, and a Microsoft provider may only do so for one concrete tenant: on
/// a multi-tenant sign-in any tenant can assert any address, so nothing there
/// proves the address belongs to the account.
fn provider_trust_unverified_email(
    index: usize,
    kind: ExternalProviderKind,
    tenant: Option<&str>,
    trusted: bool,
) -> Result<bool, ConfigError> {
    if !trusted {
        return Ok(false);
    }
    match kind {
        ExternalProviderKind::Oidc => Ok(true),
        ExternalProviderKind::Microsoft => {
            if tenant.is_some_and(is_tenant_id) {
                Ok(true)
            } else {
                Err(ConfigError::Invalid(format!(
                    "auth.providers[{index}].trust_unverified_email is only allowed for a single-tenant Microsoft provider, because a `common`, `organizations`, or `consumers` sign-in cannot prove an address belongs to the account; configure the Azure Tenant ID (a GUID), or rely on the `xms_edov` claim"
                )))
            }
        }
        ExternalProviderKind::Google | ExternalProviderKind::GitHub => {
            Err(ConfigError::Invalid(format!(
                "auth.providers[{index}].trust_unverified_email is only allowed when kind = \"oidc\" or a single-tenant kind = \"microsoft\""
            )))
        }
    }
}

/// Returns the client secret, which only the named environment variable holds.
fn provider_secret(
    index: usize,
    name: Option<&str>,
    from_env: &impl Fn(&str) -> Result<Option<String>, ConfigError>,
) -> Result<String, ConfigError> {
    let name = name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            ConfigError::Invalid(format!(
                "auth.providers[{index}].client_secret_env is required"
            ))
        })?;
    match from_env(name)? {
        None => Err(ConfigError::Invalid(format!(
            "auth.providers[{index}].client_secret_env names `{name}`, which is not set"
        ))),
        Some(secret) if secret.is_empty() || secret.chars().any(char::is_control) => {
            Err(ConfigError::Invalid(format!(
                "auth.providers[{index}].client_secret_env names `{name}`, whose value is empty or carries a control character"
            )))
        }
        Some(secret) => Ok(secret),
    }
}

/// Returns the authorization scopes, defaulting to the protocol's standard set.
fn provider_scopes(
    index: usize,
    kind: ExternalProviderKind,
    scopes: Option<Vec<String>>,
) -> Result<Vec<String>, ConfigError> {
    let Some(scopes) = scopes else {
        return Ok(match kind {
            ExternalProviderKind::GitHub => vec!["read:user".to_owned(), "user:email".to_owned()],
            ExternalProviderKind::Google
            | ExternalProviderKind::Microsoft
            | ExternalProviderKind::Oidc => {
                vec![
                    "openid".to_owned(),
                    "email".to_owned(),
                    "profile".to_owned(),
                ]
            }
        });
    };
    if scopes.is_empty() {
        return Err(ConfigError::Invalid(format!(
            "auth.providers[{index}].scopes must name at least one scope"
        )));
    }
    for (scope_index, scope) in scopes.iter().enumerate() {
        if !(1..=128).contains(&scope.len())
            || scope
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(ConfigError::Invalid(format!(
                "auth.providers[{index}].scopes[{scope_index}] is 1 to 128 bytes without whitespace"
            )));
        }
    }
    // The identity token every OpenID Connect provider signs is asked for with
    // `openid`; a scope list that drops it silently turns the sign-in into one
    // that never proves an identity, so the deployment refuses to start.
    if kind != ExternalProviderKind::GitHub && !scopes.iter().any(|scope| scope == "openid") {
        return Err(ConfigError::Invalid(format!(
            "auth.providers[{index}].scopes must include `openid` when kind = {}",
            kind_name(kind)
        )));
    }

    Ok(scopes)
}

/// Returns the configuration name of one provider kind.
fn kind_name(kind: ExternalProviderKind) -> &'static str {
    match kind {
        ExternalProviderKind::Google => "\"google\"",
        ExternalProviderKind::GitHub => "\"github\"",
        ExternalProviderKind::Microsoft => "\"microsoft\"",
        ExternalProviderKind::Oidc => "\"oidc\"",
    }
}

/// Returns the admitted email domains, normalized to lowercase and deduplicated.
fn provider_email_domains(index: usize, domains: &[String]) -> Result<Vec<String>, ConfigError> {
    let mut allowed = Vec::with_capacity(domains.len());
    let mut seen = std::collections::HashSet::with_capacity(domains.len());
    for (domain_index, domain) in domains.iter().enumerate() {
        let domain = domain.to_ascii_lowercase();
        if !valid_email_domain(&domain) {
            return Err(ConfigError::Invalid(format!(
                "auth.providers[{index}].allowed_email_domains[{domain_index}] is a domain with at least one dot, without spaces or an @"
            )));
        }
        if seen.insert(domain.clone()) {
            allowed.push(domain);
        }
    }

    Ok(allowed)
}

/// Whether a provider id is lowercase letters, digits, and inner hyphens.
fn valid_provider_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Whether an issuer is a base HTTPS (or loopback HTTP) address.
///
/// The query and fragment are refused because an issuer names an identity, not
/// a resource; userinfo would put a credential in the configuration. A path
/// with a doubled slash is refused as well: to a URL parser `//` begins another
/// authority, so such an issuer could name a different host than it reads.
fn valid_issuer(issuer: &str) -> bool {
    if issuer.contains('?') || !neha::record::McpServerAdded::valid_url(issuer) {
        return false;
    }
    let path = issuer
        .split_once("://")
        .map(|(_, rest)| rest.find('/').map_or("", |start| &rest[start..]))
        .unwrap_or_default();

    !path.contains("//")
}

/// Whether a tenant is one Entra ID sentinel or one tenant's GUID.
///
/// A domain name is not a tenant: Entra ID writes the tenant ID into `iss` and
/// `tid` however the portal names the tenant, so a configured domain could
/// never match a signed token.
fn valid_tenant(tenant: &str) -> bool {
    matches!(tenant, "common" | "organizations" | "consumers") || is_tenant_id(tenant)
}

/// Whether a domain admits an email address.
fn valid_email_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 || !domain.contains('.') {
        return false;
    }
    domain.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    })
}

/// The optional host configuration; deployment-wide sections belong here.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostConfigDocument {
    #[serde(default)]
    storage: Option<StorageSettings>,
    #[serde(default)]
    auth: Option<AuthSettings>,
    #[serde(default)]
    plugins: Option<PluginsSettings>,
    #[serde(default)]
    mcp: Option<McpSettings>,
    #[serde(default)]
    features: Option<FeaturesSettings>,
}

/// The legacy root configuration; its storage section selects the store.
#[derive(Debug, Default, Deserialize)]
struct RootConfigDocument {
    #[serde(default)]
    storage: StorageSettings,
    #[serde(default)]
    auth: Option<AuthSettings>,
    #[serde(default)]
    plugins: Option<PluginsSettings>,
    #[serde(default)]
    mcp: Option<McpSettings>,
    #[serde(default)]
    features: Option<FeaturesSettings>,
}

/// The `[plugins]` section.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginsSettings {
    sources: Option<Vec<String>>,
    indexes: Option<Vec<String>>,
    builtin_index: Option<bool>,
    hidden_builtins: Option<Vec<String>>,
    trusted_indexes: Option<Vec<String>>,
    public_directory_kind: Option<String>,
    public_directory_url: Option<String>,
    allow_custom_mcp_urls: Option<bool>,
}

impl PluginsSettings {
    fn into_plugins(self) -> Result<PluginsConfig, ConfigError> {
        let public_directory_kind = match self.public_directory_kind.as_deref() {
            Some(kind) => Some(PublicDirectoryKind::parse(kind.trim()).ok_or_else(|| {
                ConfigError::Invalid(
                    "plugins.public_directory_kind is `integrations_sh` or `mcp_registry`"
                        .to_owned(),
                )
            })?),
            None => None,
        };
        validate_plugins_config(PluginsConfig {
            sources: self.sources.unwrap_or_default(),
            indexes: self.indexes.unwrap_or_default(),
            builtin_index: self.builtin_index.unwrap_or(true),
            hidden_builtins: self.hidden_builtins.unwrap_or_default(),
            trusted_indexes: self.trusted_indexes.unwrap_or_default(),
            public_directory_kind,
            public_directory_url: self.public_directory_url,
            allow_custom_mcp_urls: self.allow_custom_mcp_urls.unwrap_or(true),
        })
    }
}

/// The `[skills]` section.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillsSettings {
    /// Whether skills are instructions only, so their scripts never run.
    instructions_only: Option<bool>,
}

/// The `[public_pages]` section, before the environment has its say.
///
/// The same shape reads `NEHA_PUBLIC_PAGES_ORIGIN` and
/// `NEHA_ALLOW_PUBLIC_PAGE_LINKS`; the environment wins over the file per
/// key, the way `NEHA_STORAGE_*` win over `[storage]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicPagesSettings {
    origin: Option<String>,
    allow_public_page_links: Option<bool>,
}

impl PublicPagesSettings {
    /// Reads the public Pages switches from the environment.
    fn from_env_lookup(
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ConfigError> {
        let origin = PublicPagesConfig::origin_from_env_lookup(&mut lookup)?;

        Ok(Self {
            origin,
            allow_public_page_links: env_bool(&mut lookup, "NEHA_ALLOW_PUBLIC_PAGE_LINKS")?,
        })
    }

    /// Resolves the file section under the environment: an environment value
    /// replaces the file's, and without either the link switch follows the
    /// origin, since an operator who names an origin means to link to it.
    fn resolve(self, env: Self) -> Result<PublicPagesConfig, ConfigError> {
        let origin = match (env.origin, self.origin) {
            (Some(origin), _) => Some(origin),
            (None, Some(raw)) => {
                Some(PublicPagesConfig::parse_origin(&raw).map_err(|detail| {
                    ConfigError::Invalid(format!("public_pages.origin {detail}"))
                })?)
            }
            (None, None) => None,
        };
        let allow_public_page_links = env
            .allow_public_page_links
            .or(self.allow_public_page_links)
            .unwrap_or(origin.is_some());

        Ok(PublicPagesConfig {
            // A switch without an origin has nothing to link to.
            allow_public_page_links: allow_public_page_links && origin.is_some(),
            origin,
        })
    }
}

/// The `[approvals]` section.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalsSettings {
    review_model: Option<String>,
    review_timeout: Option<String>,
}

impl ApprovalsSettings {
    fn into_approvals(self) -> Result<ApprovalsConfig, ConfigError> {
        let default = ApprovalsConfig::default();
        let review_model = match self.review_model {
            None => None,
            Some(value) => {
                let value = value.trim();
                if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
                    return Err(ConfigError::Invalid(
                        "approvals.review_model must be 1 to 256 printable bytes".to_owned(),
                    ));
                }
                Some(value.to_owned())
            }
        };
        let review_timeout = match self.review_timeout {
            None => default.review_timeout,
            Some(text) => parse_review_timeout(&text).ok_or_else(|| {
                ConfigError::Invalid(
                    "approvals.review_timeout must be a duration from 1 second to 60 seconds"
                        .to_owned(),
                )
            })?,
        };

        Ok(ApprovalsConfig {
            review_model,
            review_timeout,
        })
    }
}

/// Parses the compact duration of one Auto review call.
///
/// A review holds a Run, so the value is seconds from 1 through 60: a longer
/// call falls back to asking instead of making the User wait.
fn parse_review_timeout(text: &str) -> Option<Duration> {
    let text = text.trim();
    let digits_end = text
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len());
    let amount = text[..digits_end].parse::<u64>().ok()?;
    let unit = text[digits_end..].trim();
    if !matches!(unit, "s" | "sec" | "secs" | "second" | "seconds") {
        return None;
    }

    (1..=60)
        .contains(&amount)
        .then(|| Duration::from_secs(amount))
}

/// The `[limits]` section, before its duration is checked.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsSettings {
    #[serde(default, deserialize_with = "deserialize_max_space_file_bytes")]
    max_space_file_bytes: Option<u64>,
    unattended_expiry: Option<String>,
    run_wall_clock: Option<String>,
    run_max_actions: Option<u32>,
    #[serde(alias = "standing_work_per_bot")]
    automations_per_bot: Option<u32>,
    #[serde(alias = "standing_work_concurrent")]
    automations_concurrent: Option<u32>,
    #[serde(alias = "standing_work_per_hour")]
    automations_per_hour: Option<u32>,
    #[serde(alias = "standing_work_wall_clock")]
    automation_wall_clock: Option<String>,
    #[serde(alias = "standing_work_max_actions")]
    automation_max_actions: Option<u32>,
    #[serde(alias = "standing_work_auto_pause_failures")]
    automation_auto_pause_failures: Option<u32>,
    max_thread_handoffs: Option<u32>,
    max_concurrent_runs_per_bot: Option<u32>,
    max_concurrent_subagents: Option<u32>,
    max_subagent_depth: Option<u32>,
    max_subagent_deliveries: Option<u32>,
    subagent_wall_clock: Option<String>,
    subagent_max_actions: Option<u32>,
}

// Raising the per-File upload limit must not invalidate existing Space quotas.
const MIN_SPACE_FILE_QUOTA: u64 = 32 * 1024 * 1024;

fn deserialize_max_space_file_bytes<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<u64>::deserialize(deserializer).map_err(|error| {
        serde::de::Error::custom(format!(
            "limits.max_space_file_bytes must be 0 or an integer of at least {} bytes: {error}",
            MIN_SPACE_FILE_QUOTA
        ))
    })?;
    Ok(value)
}

impl LimitsSettings {
    fn into_limits(
        self,
        max_space_file_bytes_env: Option<u64>,
    ) -> Result<LimitsConfig, ConfigError> {
        let max_space_file_bytes = match max_space_file_bytes_env {
            Some(value) => validate_max_space_file_bytes(Some(value), "NEHA_MAX_SPACE_FILE_BYTES")?,
            None => validate_max_space_file_bytes(
                self.max_space_file_bytes,
                "limits.max_space_file_bytes",
            )?,
        };
        let unattended_expiry = match self.unattended_expiry {
            Some(text) => parse_unattended_expiry(&text).ok_or_else(|| {
                ConfigError::Invalid(
                    "limits.unattended_expiry must be a duration from 1 minute to 30 days"
                        .to_owned(),
                )
            })?,
            None => LimitsConfig::default().unattended_expiry,
        };
        let default = LimitsConfig::default();
        let run_wall_clock = match self.run_wall_clock {
            Some(text) => parse_unattended_expiry(&text).ok_or_else(|| {
                ConfigError::Invalid(
                    "limits.run_wall_clock must be a duration from 1 minute to 30 days".to_owned(),
                )
            })?,
            None => default.run_wall_clock,
        };
        let run_max_actions = self.run_max_actions.unwrap_or(default.run_max_actions);
        let automation_wall_clock = match self.automation_wall_clock {
            Some(text) => parse_unattended_expiry(&text).ok_or_else(|| {
                ConfigError::Invalid(
                    "limits.automation_wall_clock must be a duration from 1 minute to 30 days"
                        .to_owned(),
                )
            })?,
            None => default.automation_wall_clock,
        };
        let automations_per_bot = self
            .automations_per_bot
            .unwrap_or(default.automations_per_bot);
        let automations_concurrent = self
            .automations_concurrent
            .unwrap_or(default.automations_concurrent);
        let automations_per_hour = self
            .automations_per_hour
            .unwrap_or(default.automations_per_hour);
        let automation_max_actions = self
            .automation_max_actions
            .unwrap_or(default.automation_max_actions);
        let automation_auto_pause_failures = self
            .automation_auto_pause_failures
            .unwrap_or(default.automation_auto_pause_failures);
        let max_thread_handoffs = self
            .max_thread_handoffs
            .unwrap_or(default.max_thread_handoffs);
        let max_concurrent_runs_per_bot = self
            .max_concurrent_runs_per_bot
            .unwrap_or(default.max_concurrent_runs_per_bot);
        let max_concurrent_subagents = self
            .max_concurrent_subagents
            .unwrap_or(default.max_concurrent_subagents);
        let max_subagent_depth = self
            .max_subagent_depth
            .unwrap_or(default.max_subagent_depth);
        if max_subagent_depth != 1 {
            return Err(ConfigError::Invalid(
                "limits.max_subagent_depth must be 1; Subagents do not nest".to_owned(),
            ));
        }
        let max_subagent_deliveries = self
            .max_subagent_deliveries
            .unwrap_or(default.max_subagent_deliveries);
        let subagent_wall_clock = match self.subagent_wall_clock {
            Some(text) => parse_unattended_expiry(&text).ok_or_else(|| {
                ConfigError::Invalid(
                    "limits.subagent_wall_clock must be a duration from 1 minute to 30 days"
                        .to_owned(),
                )
            })?,
            None => default.subagent_wall_clock,
        };
        let subagent_max_actions = self
            .subagent_max_actions
            .unwrap_or(default.subagent_max_actions);
        for (key, value, max) in [
            ("run_max_actions", run_max_actions, 100_000),
            ("automations_per_bot", automations_per_bot, 1_000),
            ("automations_concurrent", automations_concurrent, 100),
            ("automations_per_hour", automations_per_hour, 100_000),
            ("automation_max_actions", automation_max_actions, 100_000),
            (
                "automation_auto_pause_failures",
                automation_auto_pause_failures,
                1_000,
            ),
            ("max_thread_handoffs", max_thread_handoffs, 32),
            (
                "max_concurrent_runs_per_bot",
                max_concurrent_runs_per_bot,
                64,
            ),
            ("max_concurrent_subagents", max_concurrent_subagents, 64),
            ("max_subagent_depth", max_subagent_depth, 8),
            ("max_subagent_deliveries", max_subagent_deliveries, 64),
            ("subagent_max_actions", subagent_max_actions, 100_000),
        ] {
            if value == 0 || value > max {
                return Err(ConfigError::Invalid(format!(
                    "limits.{key} is from 1 through {max}"
                )));
            }
        }

        Ok(LimitsConfig {
            max_space_file_bytes,
            unattended_expiry,
            run_wall_clock,
            run_max_actions,
            automations_per_bot,
            automations_concurrent,
            automations_per_hour,
            automation_wall_clock,
            automation_max_actions,
            automation_auto_pause_failures,
            max_thread_handoffs,
            max_concurrent_runs_per_bot,
            max_concurrent_subagents,
            max_subagent_depth,
            max_subagent_deliveries,
            subagent_wall_clock,
            subagent_max_actions,
        })
    }
}

/// Reads the optional File-storage limit from the environment.
///
/// This is the only environment reader for the setting. The selected value is
/// validated with its TOML counterpart below, so both sources share one rule
/// and every refusal names the source the operator supplied. `Some(0)` is kept
/// distinct from an unset variable so it can override a TOML limit.
pub(crate) fn max_space_file_bytes_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<u64>, ConfigError> {
    let Some(value) = lookup("NEHA_MAX_SPACE_FILE_BYTES") else {
        return Ok(None);
    };
    let value = value
        .into_string()
        .map_err(|_| ConfigError::Invalid("NEHA_MAX_SPACE_FILE_BYTES is not UTF-8".to_owned()))?;
    let parsed = value.trim().parse::<u64>().map_err(|_| {
        ConfigError::Invalid(format!(
            "NEHA_MAX_SPACE_FILE_BYTES must be 0 or an integer of at least {} bytes",
            MIN_SPACE_FILE_QUOTA
        ))
    })?;
    Ok(Some(parsed))
}

/// Reads the optional Operator concurrency ceilings from the environment.
///
/// An unset or blank variable leaves that limit bounded only by its hard
/// maximum. A non-integer or out-of-range value refuses startup with the
/// variable's name.
pub(crate) fn space_limit_ceilings_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<SpaceLimitCeilings, ConfigError> {
    fn read(
        lookup: &mut impl FnMut(&str) -> Option<std::ffi::OsString>,
        name: &str,
        range: std::ops::RangeInclusive<u32>,
    ) -> Result<Option<u32>, ConfigError> {
        let Some(raw) = lookup(name) else {
            return Ok(None);
        };
        let text = raw
            .into_string()
            .map_err(|_| ConfigError::Invalid(format!("{name} is not UTF-8")))?;
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let value = text.parse::<u32>().map_err(|_| {
            ConfigError::Invalid(format!(
                "{name} must be an integer from {} through {}",
                range.start(),
                range.end()
            ))
        })?;
        if !range.contains(&value) {
            return Err(ConfigError::Invalid(format!(
                "{name} must be an integer from {} through {}",
                range.start(),
                range.end()
            )));
        }
        Ok(Some(value))
    }
    Ok(SpaceLimitCeilings {
        max_concurrent_runs_per_bot: read(
            &mut lookup,
            "NEHA_CEILING_CONCURRENT_RUNS_PER_BOT",
            neha::config::MAX_CONCURRENT_RUNS_PER_BOT_RANGE,
        )?,
        max_concurrent_subagents: read(
            &mut lookup,
            "NEHA_CEILING_CONCURRENT_SUBAGENTS",
            neha::config::MAX_CONCURRENT_SUBAGENTS_RANGE,
        )?,
        automations_concurrent: read(
            &mut lookup,
            "NEHA_CEILING_AUTOMATIONS_CONCURRENT",
            neha::config::AUTOMATIONS_CONCURRENT_RANGE,
        )?,
    })
}

/// Warns when a configured baseline exceeds an Operator ceiling.
///
/// Startup does not fail: the runtime resolves `min(baseline, ceiling)` so an
/// Operator can lower a ceiling before rebuilding every Space's config file.
fn warn_when_baseline_exceeds_ceilings(limits: &LimitsConfig, ceilings: &SpaceLimitCeilings) {
    for (name, baseline, ceiling) in [
        (
            "max_concurrent_runs_per_bot",
            limits.max_concurrent_runs_per_bot,
            ceilings.max_concurrent_runs_per_bot,
        ),
        (
            "max_concurrent_subagents",
            limits.max_concurrent_subagents,
            ceilings.max_concurrent_subagents,
        ),
        (
            "automations_concurrent",
            limits.automations_concurrent,
            ceilings.automations_concurrent,
        ),
    ] {
        if let Some(ceiling) = ceiling
            && baseline > ceiling
        {
            tracing::warn!(
                target: "neha::config",
                limit = name,
                baseline,
                ceiling,
                "configured concurrency baseline exceeds the Operator ceiling; the runtime clamps it"
            );
        }
    }
}

fn validate_max_space_file_bytes(
    value: Option<u64>,
    source: &str,
) -> Result<Option<u64>, ConfigError> {
    match value {
        None | Some(0) => Ok(None),
        Some(value) if value < MIN_SPACE_FILE_QUOTA => Err(ConfigError::Invalid(format!(
            "{source} must be 0 or at least {} bytes",
            MIN_SPACE_FILE_QUOTA
        ))),
        Some(value) => Ok(Some(value)),
    }
}

/// Parses a compact duration such as `30m`, `1h30m`, or `2 days`.
fn parse_unattended_expiry(text: &str) -> Option<Duration> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();
    let mut at = 0;
    let mut total = Duration::ZERO;
    while at < bytes.len() {
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        if start == at {
            return None;
        }
        let amount = text[start..at].parse::<u64>().ok()?;
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while at < bytes.len() && bytes[at].is_ascii_alphabetic() {
            at += 1;
        }
        let seconds = match &text[start..at] {
            "s" | "sec" | "secs" | "second" | "seconds" => amount,
            "m" | "min" | "mins" | "minute" | "minutes" => amount.checked_mul(60)?,
            "h" | "hr" | "hrs" | "hour" | "hours" => amount.checked_mul(60 * 60)?,
            "d" | "day" | "days" => amount.checked_mul(24 * 60 * 60)?,
            _ => return None,
        };
        total = total.checked_add(Duration::from_secs(seconds))?;
    }
    (Duration::from_secs(60)..=Duration::from_secs(30 * 24 * 60 * 60))
        .contains(&total)
        .then_some(total)
}

/// The `[catalog]` section, before its values are checked against each other.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogSettings {
    url: Option<String>,
    refresh_hours: Option<u64>,
}

impl CatalogSettings {
    fn into_catalog(self) -> Result<CatalogConfig, ConfigError> {
        let default = CatalogConfig::default();
        let url = match self.url {
            Some(url) => {
                if url.is_empty() {
                    return Err(ConfigError::Invalid(
                        "catalog.url must not be empty".to_owned(),
                    ));
                }
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    return Err(ConfigError::Invalid(
                        "catalog.url must start with \"http://\" or \"https://\"".to_owned(),
                    ));
                }
                url
            }
            None => default.url,
        };

        Ok(CatalogConfig {
            url,
            refresh_hours: self.refresh_hours.unwrap_or(default.refresh_hours),
        })
    }
}

/// The `[storage]` section, before its values are checked against each other.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct StorageSettings {
    backend: Option<String>,
    bucket: Option<String>,
    region: Option<String>,
    prefix: Option<String>,
    endpoint: Option<String>,
    profile: Option<String>,
    virtual_host: Option<bool>,
    sse_kms_key_id: Option<String>,
}

impl StorageSettings {
    fn from_env_lookup(
        lookup: impl Fn(&str) -> Result<Option<String>, ConfigError>,
    ) -> Result<Option<Storage>, ConfigError> {
        let bucket = lookup("NEHA_STORAGE_BUCKET")?;
        let region = lookup("NEHA_STORAGE_REGION")?;
        let endpoint = lookup("NEHA_STORAGE_ENDPOINT")?;
        let prefix = lookup("NEHA_STORAGE_PREFIX")?;
        let profile = lookup("NEHA_STORAGE_PROFILE")?;
        let virtual_host = lookup("NEHA_STORAGE_VIRTUAL_HOST")?;
        let sse_kms_key_id = lookup("NEHA_STORAGE_SSE_KMS_KEY_ID")?;
        if [
            &bucket,
            &region,
            &endpoint,
            &prefix,
            &profile,
            &virtual_host,
            &sse_kms_key_id,
        ]
        .iter()
        .all(|value| value.is_none())
        {
            return Ok(None);
        }

        let virtual_host = virtual_host
            .as_deref()
            .map(|value| match value.trim().to_ascii_lowercase().as_str() {
                "1" | "true" => Ok(true),
                "0" | "false" => Ok(false),
                _ => Err(ConfigError::Invalid(
                    "NEHA_STORAGE_VIRTUAL_HOST must be 1, true, 0, or false".to_owned(),
                )),
            })
            .transpose()?;
        let trimmed = |value: Option<String>| value.map(|value| value.trim().to_owned());

        Ok(Some(
            Self {
                backend: Some("s3".to_owned()),
                bucket: trimmed(bucket),
                region: trimmed(region),
                endpoint: trimmed(endpoint),
                prefix: trimmed(prefix),
                profile: trimmed(profile),
                virtual_host,
                sse_kms_key_id: trimmed(sse_kms_key_id),
            }
            .into_storage()?,
        ))
    }

    fn into_storage(self) -> Result<Storage, ConfigError> {
        match self.backend.as_deref().unwrap_or("local") {
            "local" => self.into_local(),
            "s3" => self.into_s3(),
            other => Err(ConfigError::Invalid(format!(
                "storage.backend must be \"local\" or \"s3\", not {other:?}"
            ))),
        }
    }

    fn into_local(self) -> Result<Storage, ConfigError> {
        let s3_fields = [
            ("bucket", self.bucket.is_some()),
            ("region", self.region.is_some()),
            ("prefix", self.prefix.is_some()),
            ("endpoint", self.endpoint.is_some()),
            ("profile", self.profile.is_some()),
            ("virtual_host", self.virtual_host.is_some()),
            ("sse_kms_key_id", self.sse_kms_key_id.is_some()),
        ];
        if let Some((field, _)) = s3_fields.iter().find(|(_, set)| *set) {
            return Err(ConfigError::Invalid(format!(
                "storage.{field} is only allowed with storage.backend = \"s3\""
            )));
        }

        Ok(Storage::Local)
    }

    fn into_s3(self) -> Result<Storage, ConfigError> {
        let bucket = required(self.bucket, "bucket")?;
        let region = required(self.region, "region")?;
        let endpoint = required(self.endpoint, "endpoint")?;
        if !endpoint.starts_with("http://") && !endpoint.starts_with("https://") {
            return Err(ConfigError::Invalid(
                "storage.endpoint must start with \"http://\" or \"https://\"".to_owned(),
            ));
        }
        let prefix = prefix(self.prefix.unwrap_or_default())?;
        let profile = optional_non_empty(self.profile, "profile")?;
        let sse_kms_key_id = optional_non_empty(self.sse_kms_key_id, "sse_kms_key_id")?;

        Ok(Storage::S3(S3Storage {
            bucket,
            region,
            prefix,
            endpoint,
            profile,
            virtual_host: self.virtual_host.unwrap_or(false),
            sse_kms_key_id,
        }))
    }
}

/// Returns one required, non-empty S3 value.
fn required(value: Option<String>, field: &str) -> Result<String, ConfigError> {
    match value {
        Some(value) if !value.trim().is_empty() => Ok(value.trim().to_owned()),
        _ => Err(ConfigError::Invalid(format!(
            "storage.{field} is required when storage.backend = \"s3\""
        ))),
    }
}

/// Returns one optional S3 value, refusing a blank string that would otherwise
/// pass startup and fail on the first read or write.
fn optional_non_empty(value: Option<String>, field: &str) -> Result<Option<String>, ConfigError> {
    match value {
        None => Ok(None),
        Some(value) if !value.trim().is_empty() => Ok(Some(value.trim().to_owned())),
        Some(_) => Err(ConfigError::Invalid(format!(
            "storage.{field} must not be empty"
        ))),
    }
}

/// Returns the normalized key prefix, refusing values that could escape it.
///
/// The leading slash is checked before trailing slashes are trimmed, so a
/// prefix that is only slashes cannot become the empty prefix.
fn prefix(value: String) -> Result<String, ConfigError> {
    if value.starts_with('/') {
        return Err(ConfigError::Invalid(
            "storage.prefix must not start with '/'".to_owned(),
        ));
    }
    let prefix = value.trim_end_matches('/');
    if prefix.contains("..") {
        return Err(ConfigError::Invalid(
            "storage.prefix must not contain \"..\"".to_owned(),
        ));
    }
    if prefix.contains('\\') {
        return Err(ConfigError::Invalid(
            "storage.prefix must not contain a backslash".to_owned(),
        ));
    }

    Ok(prefix.to_owned())
}

/// Turns a TOML failure into an error that never carries the document text.
///
/// The file may hold a secret, and `toml::de::Error`'s `Display` quotes the
/// offending line. Only the position and the message are kept.
fn parse_failure(path: &std::path::Path, text: &str, error: toml::de::Error) -> ConfigError {
    let (line, column) = error
        .span()
        .map_or((1, 1), |span| position(text, span.start));

    ConfigError::Parse {
        path: path.to_path_buf(),
        line,
        column,
        message: error.message().to_owned(),
    }
}

/// Returns the 1-based line and column of a byte offset.
fn position(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(1, |line| line.chars().count() + 1);

    (line, column)
}

#[cfg(test)]
mod tests;
