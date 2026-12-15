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
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::OAuthTokenAuthMethod;
use serde::Deserialize;
use thiserror::Error;

use crate::home::Home;
use crate::kek;
use crate::net::OutboundAllowEntry;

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
    /// Which remote MCP servers the Operator preconfigured an OAuth client for.
    pub mcp: McpConfig,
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
    /// Which remote MCP servers the Operator preconfigured an OAuth client for.
    pub mcp: McpConfig,
}

/// The `[mcp]` section of a Space's configuration.
///
/// A preconfigured OAuth client is deployment data, not record data: it names
/// no credential that belongs to one User, so every Space member reaches the
/// server through the client the Operator registered. A Space Admin may still
/// configure the Space's own client for one server; that one wins.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpConfig {
    /// The OAuth clients the Operator preconfigured, matched by server URL.
    pub oauth_clients: Vec<OAuthClientConfig>,
}

/// One OAuth client an Operator preconfigured for a remote MCP server.
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthClientConfig {
    /// The exact MCP server URL the client belongs to.
    pub url: String,
    /// The public client identifier the authorization server issued.
    pub client_id: String,
    /// The confidential client's secret, read from `client_secret_env`.
    pub client_secret: Option<String>,
    /// How the client presents its secret at the token endpoint.
    pub auth_method: OAuthTokenAuthMethod,
    /// The scope the client asks for; absent asks for what discovery names.
    pub scopes: Option<String>,
    /// Whether the authorization request carries the RFC 8707 `resource`.
    ///
    /// A standard MCP authorization server requires it. The switch exists only
    /// for a provider known to reject the parameter, and defaults to true so
    /// security never depends on an operator remembering it.
    pub send_resource: bool,
}

impl std::fmt::Debug for OAuthClientConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A configuration printed for a log must not print its secret: the
        // deployment's environment variable is the only place the value lives
        // outside the token request.
        formatter
            .debug_struct("OAuthClientConfig")
            .field("url", &self.url)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("auth_method", &self.auth_method)
            .field("scopes", &self.scopes)
            .field("send_resource", &self.send_resource)
            .finish()
    }
}

impl OAuthClientConfig {
    /// Whether this client is the one for an MCP server address.
    #[must_use]
    pub fn matches(&self, url: &str) -> bool {
        self.url == url
    }
}

/// The deployment topology an Operator selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeploymentMode {
    /// A Space on the User's own machine.
    #[default]
    Local,
    /// One Hosted Space on one host.
    Standalone,
    /// A Hosted Space in a multi-node Kubernetes cluster.
    Cluster,
}

impl DeploymentMode {
    /// Reads `NEHA_DEPLOYMENT_MODE`; an unset value keeps the local default.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_env_lookup(|name| std::env::var_os(name))
    }

    pub(crate) fn from_env_lookup(
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ConfigError> {
        let Some(value) = utf8_env(&mut lookup, "NEHA_DEPLOYMENT_MODE")? else {
            return Ok(Self::default());
        };
        match value.trim().to_ascii_lowercase().as_str() {
            "local" => Ok(Self::Local),
            "standalone" => Ok(Self::Standalone),
            "cluster" => Ok(Self::Cluster),
            _ => Err(ConfigError::Invalid(
                "NEHA_DEPLOYMENT_MODE must be \"local\", \"standalone\", or \"cluster\"".to_owned(),
            )),
        }
    }

    /// Returns whether this is a Cluster deployment.
    #[must_use]
    pub fn is_cluster(self) -> bool {
        self == Self::Cluster
    }

    /// Returns whether this deployment requires PostgreSQL.
    ///
    /// SQLite is reserved for Local (single-machine) mode; every service
    /// deployment (`Standalone` and `Cluster`) uses PostgreSQL.
    #[must_use]
    pub fn requires_postgres(self) -> bool {
        matches!(self, Self::Standalone | Self::Cluster)
    }

    /// Returns the human-readable label used in startup diagnostics.
    #[must_use]
    fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Standalone => "Standalone",
            Self::Cluster => "Cluster",
        }
    }
}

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
    /// The external providers, in the order the sign-in page shows them.
    pub providers: Vec<ExternalProvider>,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            password_login: true,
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

    /// Refuses external sign-in on a deployment that cannot offer it.
    pub fn validate_for(&self, deployment: DeploymentMode) -> Result<(), ConfigError> {
        if deployment != DeploymentMode::Local || (self.password_login && self.providers.is_empty())
        {
            return Ok(());
        }

        Err(ConfigError::Invalid(
            "a Local deployment does not offer external sign-in; the [auth] section belongs to a Hosted deployment"
                .to_owned(),
        ))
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

/// The address one deployment gives its only Space when it hosts one.
pub const DEFAULT_SPACE_ADDRESS: &str = "default";

/// The compute pool a Process belongs to when `NEHA_COMPUTE_POOL` is unset.
pub const DEFAULT_COMPUTE_POOL: &str = "default";

/// The longest valid compute pool name, in ASCII bytes.
pub const COMPUTE_POOL_MAX_LEN: usize = 32;

/// Returns whether `value` is a valid compute pool name.
///
/// A pool name matches `[a-z0-9][a-z0-9-]{0,31}`: it starts with an ASCII
/// lowercase letter or digit and continues with at most 31 ASCII lowercase
/// letters, digits, or hyphens.
#[must_use]
pub fn valid_compute_pool(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > COMPUTE_POOL_MAX_LEN {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

/// Reads `NEHA_COMPUTE_POOL`; an unset or empty value names the default pool.
pub fn compute_pool_from_env() -> Result<String, ConfigError> {
    let Some(value) = std::env::var_os("NEHA_COMPUTE_POOL") else {
        return Ok(DEFAULT_COMPUTE_POOL.to_owned());
    };
    let value = value
        .to_str()
        .ok_or_else(|| ConfigError::Invalid("NEHA_COMPUTE_POOL is not UTF-8".to_owned()))?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_COMPUTE_POOL.to_owned());
    }
    if !valid_compute_pool(trimmed) {
        return Err(ConfigError::Invalid(
            "NEHA_COMPUTE_POOL must match [a-z0-9][a-z0-9-]{0,31}".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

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

/// The default number of silent days before a Hosted Computer Workspace is
/// archived. Zero disables archiving, which keeps Local, Docker, and existing
/// deployments unchanged.
pub const DEFAULT_WORKSPACE_ARCHIVE_IDLE_DAYS: u32 = 0;

/// The largest accepted `NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` value (ten years).
pub const MAX_WORKSPACE_ARCHIVE_IDLE_DAYS: u32 = 3_650;

/// Whether Hosted Computer Workspaces should be archived, and after how many
/// silent days.
///
/// `enabled` is false when the deployment keeps every Desktop awake with
/// `NEHA_WORKER_ALWAYS_ON`; an always-on deployment must neither archive a
/// Workspace nor schedule a wakeup to consider archiving it. `idle_days` is
/// zero when the feature is off, so the default configuration produces no
/// archive deadlines at all.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceArchivePolicy {
    /// Silent days before an eligible Workspace is due for archiving.
    pub idle_days: u32,
    /// False when the deployment keeps every Worker awake.
    pub enabled: bool,
}

impl Default for WorkspaceArchivePolicy {
    fn default() -> Self {
        Self {
            idle_days: DEFAULT_WORKSPACE_ARCHIVE_IDLE_DAYS,
            enabled: true,
        }
    }
}

impl WorkspaceArchivePolicy {
    /// Returns whether archiving is configured to produce archive deadlines.
    #[must_use]
    pub const fn is_active(self) -> bool {
        self.enabled && self.idle_days > 0
    }
}

/// Reads the Workspace archive policy from the process environment.
///
/// `NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` is an integer number of days from 0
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
    let idle_days = match utf8_env(&mut lookup, "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS")? {
        None => DEFAULT_WORKSPACE_ARCHIVE_IDLE_DAYS,
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                DEFAULT_WORKSPACE_ARCHIVE_IDLE_DAYS
            } else {
                let days = trimmed.parse::<u32>().map_err(|_| {
                    ConfigError::Invalid(format!(
                        "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS must be an integer from 0 through {MAX_WORKSPACE_ARCHIVE_IDLE_DAYS} days"
                    ))
                })?;
                if days > MAX_WORKSPACE_ARCHIVE_IDLE_DAYS {
                    return Err(ConfigError::Invalid(format!(
                        "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS must be an integer from 0 through {MAX_WORKSPACE_ARCHIVE_IDLE_DAYS} days"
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
    let Some(value) = utf8_env(&mut lookup, "NEHA_ALLOW_PRIVATE_ENDPOINTS")? else {
        return Ok(None);
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "" => Ok(None),
        "1" | "true" => Ok(Some(true)),
        "0" | "false" => Ok(Some(false)),
        _ => Err(ConfigError::Invalid(
            "NEHA_ALLOW_PRIVATE_ENDPOINTS must be \"true\", \"false\", \"1\", or \"0\"".to_owned(),
        )),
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

pub use neha_mcp::SecurityPolicy;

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
}

impl DeploymentPolicy {
    /// Resolves the policy a deployment runs under before it opens a listener.
    ///
    /// `multi_space` is the Operator's request to host many Spaces, `domain`
    /// is the public host that request needs, `worker_backed` is whether a
    /// Supervisor supplies the deployment's Hosted Computers, and
    /// `containerized` is whether this Space runs in its container image
    /// (`NEHA_CONTAINERIZED=1`).
    ///
    /// The two last values answer different questions and both are needed: a
    /// containerized Space has no supported local-process sandbox even when it
    /// disables its Workers, and a Local Space keeps its local `stdio` sandbox
    /// even when a Supervisor supplies its Hosted Computers. A missing value
    /// never widens the policy: a containerized Space and a Worker-backed
    /// Hosted Space both refuse `stdio` MCP servers.
    pub fn resolve(
        deployment: DeploymentMode,
        multi_space: bool,
        domain: Option<&str>,
        worker_backed: bool,
        containerized: bool,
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
                    allow_stdio_mcp: false,
                    allow_private_endpoints: false,
                    outbound_proxy: None,
                    outbound_allowlist: Arc::from([]),
                },
                max_spaces,
            });
        }
        Ok(Self {
            ux_mode: UxMode::Single,
            address_mode: AddressMode::SingleOrigin {
                default_address: DEFAULT_SPACE_ADDRESS.to_owned(),
            },
            security: SecurityPolicy {
                require_email: deployment != DeploymentMode::Local,
                allow_stdio_mcp: !deployment.is_cluster()
                    && !containerized
                    && (deployment == DeploymentMode::Local || !worker_backed),
                allow_private_endpoints: true,
                outbound_proxy: None,
                outbound_allowlist: Arc::from([]),
            },
            max_spaces: Some(1),
        })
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

/// Whether this process runs inside the Space's container image.
///
/// The image sets the variable itself, so a containerized Deployment that
/// disables its Workers still refuses `stdio` MCP servers: the flag states the
/// runtime boundary rather than the presence of a Supervisor, which is why a
/// missing variable can only narrow the policy at the callers that know the
/// Worker configuration.
#[must_use]
#[doc(hidden)]
pub fn containerized_space() -> bool {
    containerized_from_lookup(|name| std::env::var_os(name))
}

fn containerized_from_lookup(mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>) -> bool {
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
    /// Parses and validates database environment variables once for `deployment`.
    pub fn from_env(deployment: DeploymentMode) -> Result<Self, ConfigError> {
        Self::from_env_lookup(deployment, |name| std::env::var_os(name))
    }

    /// Returns whether this plan selects PostgreSQL.
    #[must_use]
    pub fn is_postgres(&self) -> bool {
        matches!(self, Self::Postgres { .. })
    }

    pub(crate) fn from_env_lookup(
        deployment: DeploymentMode,
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ConfigError> {
        let database = utf8_env(&mut lookup, "NEHA_DATABASE_URL")?;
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

        let max_connections = match utf8_env(&mut lookup, "NEHA_PG_MAX_CONNECTIONS")? {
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

        let init_url = match utf8_env(&mut lookup, "NEHA_PG_INIT_DATABASE_URL")? {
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

        let statement_cache = match utf8_env(&mut lookup, "NEHA_PG_STATEMENT_CACHE")? {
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

/// The Hosted Computer worker subsystem mode resolved once at startup.
#[derive(Debug, Clone)]
pub enum WorkerPlan {
    /// Process-local Hosted Computers (Local or Standalone without a Supervisor).
    LocalOnly,
    /// Workers explicitly disabled (`NEHA_WORKERS_DISABLED=true`) or absent on a stateless Host.
    Disabled,
    /// Worker containers managed by a configured Supervisor (`NEHA_WORKER_SUPERVISOR_URL`).
    Supervisor(Box<crate::workers::WorkerConfig>),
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

    /// Builds a [`WorkerPlan`] from an optional [`crate::workers::WorkerConfig`]
    /// and a disabled flag, matching the Space's Hosted Computer backend rules.
    #[must_use]
    pub fn from_parts(
        worker_config: Option<crate::workers::WorkerConfig>,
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
    pub fn supervisor(&self) -> Option<&crate::workers::WorkerConfig> {
        match self {
            Self::Supervisor(config) => Some(config.as_ref()),
            Self::LocalOnly | Self::Disabled => None,
        }
    }

    /// Consumes this plan and returns the Supervisor configuration when present.
    #[must_use]
    pub fn into_supervisor(self) -> Option<crate::workers::WorkerConfig> {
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
            ParsedWorkerMode::Supervisor(url) => Ok(Self::Supervisor(Box::new(
                crate::workers::WorkerConfig::from_supervisor_url_lookup(url, lookup),
            ))),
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
    pub proxy: crate::proxy::ProxyConfig,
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
        let proxy = crate::proxy::ProxyConfig::from_env_lookup(deployment, &mut lookup)
            .map_err(ConfigError::Invalid)?;
        let max_spaces = max_spaces_from_lookup(&mut lookup)?;
        let private_endpoints_override = private_endpoints_override_from_lookup(&mut lookup)?;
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
        .with_outbound_allowlist(outbound_allowlist)
        .with_private_endpoints(private_endpoints_override)
        .with_outbound_proxy(outbound_proxy);
        let passivation_idle = passivation_idle_from_lookup(&mut lookup);
        let gateway_url = gateway_url_from_lookup(&mut lookup);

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
        })
    }
}

/// Credential directories outside the Space home that a `stdio` sandbox must
/// deny, as a start entry resolved them.
///
/// The Space resolves its own roots. An entry that knows where this machine's
/// credential files live (the Computer configuration directory, the CLI
/// session credential, and the Space tickets) adds them here and says whether
/// every expected location resolved. A host-native `stdio` policy refuses to
/// start on an incomplete fence rather than run with fewer denies.
#[derive(Clone, Debug, Default)]
pub enum PrivateRoots {
    /// The caller does not manage credential roots. In-process starts and
    /// tests use this; no completeness check applies.
    #[default]
    Unspecified,
    /// The caller resolved this machine's credential roots.
    Resolved {
        /// Every root it could resolve.
        roots: Vec<PathBuf>,
        /// Whether every expected credential location resolved.
        complete: bool,
    },
}

impl PrivateRoots {
    /// Builds the resolved form from the roots a start entry found.
    #[must_use]
    pub fn resolved(roots: impl IntoIterator<Item = PathBuf>, complete: bool) -> Self {
        Self::Resolved {
            roots: roots.into_iter().collect(),
            complete,
        }
    }

    /// Returns the roots to add to the Space's own private roots.
    #[must_use]
    pub fn roots(&self) -> &[PathBuf] {
        match self {
            Self::Unspecified => &[],
            Self::Resolved { roots, .. } => roots,
        }
    }

    /// Whether every expected credential location resolved.
    ///
    /// An unspecified caller does not ask for the check, so it reads as
    /// complete for the in-process starts that never resolved credentials.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        match self {
            Self::Unspecified => true,
            Self::Resolved { complete, .. } => *complete,
        }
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

/// The package sources and indexes a Space may read.
///
/// An empty source list allows no repositories or directories. The built-in
/// official directory is available unless `builtin_index` disables it; the
/// Admin names any additional package indexes to browse and install from.
#[derive(Clone, Debug)]
pub struct PluginsConfig {
    /// Source prefixes a package may come from.
    pub sources: Vec<String>,
    /// Index base URLs, without their trailing slashes.
    pub indexes: Vec<String>,
    /// Whether the built-in official directory is available.
    pub builtin_index: bool,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            indexes: Vec::new(),
            builtin_index: true,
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

/// What the Space does with the scripts a skill carries.
#[derive(Clone, Copy, Debug, Default)]
pub struct SkillsConfig {
    /// Whether the Space treats skills as instructions only, so the scripts of
    /// a skill never reach a Computer.
    pub instructions_only: bool,
}

/// Limits for unattended work and for each Run.
#[derive(Clone, Copy, Debug)]
pub struct LimitsConfig {
    /// How long an unattended Approval, credential request, or Question waits.
    pub unattended_expiry: Duration,
    /// The global wall-clock budget of one Run; Standing Work uses the stricter
    /// of this and its own limit.
    pub run_wall_clock: Duration,
    /// The global Action budget of one Run; Standing Work uses the stricter of
    /// this and its own limit.
    pub run_max_actions: u32,
    /// How many Standing Work items one Bot may hold.
    pub standing_work_per_bot: u32,
    /// How many Standing Work runs one Space may run at once.
    pub standing_work_concurrent: u32,
    /// How many Standing Work firings one Space may record per hour.
    pub standing_work_per_hour: u32,
    /// The Standing Work wall-clock budget, capped by the global Run budget.
    pub standing_work_wall_clock: Duration,
    /// The Standing Work Action budget, capped by the global Run budget.
    pub standing_work_max_actions: u32,
    /// How many consecutive failed normal runs pause Standing Work.
    pub standing_work_auto_pause_failures: u32,
    /// How many automatic Thread handoffs may follow one human Message.
    pub max_thread_handoffs: u32,
    /// How many Subagents one Bot may run at once.
    pub max_concurrent_subagents: u32,
    /// How deep Subagents may nest.
    pub max_subagent_depth: u32,
    /// How many finished Subagents may wake their parent without a new User
    /// Message.
    pub max_subagent_deliveries: u32,
    /// The Subagent wall-clock budget, capped by the global Run budget.
    pub subagent_wall_clock: Duration,
    /// The Subagent Action budget, capped by the global Run budget.
    pub subagent_max_actions: u32,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            unattended_expiry: Duration::from_secs(30 * 60),
            run_wall_clock: Duration::from_secs(24 * 60 * 60),
            run_max_actions: 2_000,
            standing_work_per_bot: 50,
            standing_work_concurrent: 3,
            standing_work_per_hour: 60,
            standing_work_wall_clock: Duration::from_secs(60 * 60),
            standing_work_max_actions: 200,
            standing_work_auto_pause_failures: 5,
            max_thread_handoffs: 8,
            max_concurrent_subagents: 4,
            max_subagent_depth: 1,
            max_subagent_deliveries: 8,
            subagent_wall_clock: Duration::from_secs(30 * 60),
            subagent_max_actions: 100,
        }
    }
}

/// The models.dev catalog.
#[derive(Clone, Debug)]
pub struct CatalogConfig {
    /// The address the catalog is fetched from.
    pub url: String,
    /// How many hours a cached catalog stays fresh; 0 disables background refresh.
    pub refresh_hours: u64,
}

/// The default refresh interval of a cached catalog.
const DEFAULT_REFRESH_HOURS: u64 = 24;

impl Default for CatalogConfig {
    fn default() -> Self {
        Self {
            url: crate::catalog::DEFAULT_URL.to_owned(),
            refresh_hours: DEFAULT_REFRESH_HOURS,
        }
    }
}

impl Config {
    /// Reads the deployment's Workspace archive policy from the environment.
    ///
    /// This is the single getter a Space startup or the archive state machine
    /// needs: `NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` and `NEHA_WORKER_ALWAYS_ON`
    /// are deployment settings, not `config.toml` sections.
    pub fn workspace_archive_policy() -> Result<WorkspaceArchivePolicy, ConfigError> {
        workspace_archive_policy_from_env()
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
        Self::load_with_storage_lookup(home, storage, storage_from_env)
    }

    fn load_with_storage_lookup(
        home: &Home,
        storage: Option<Storage>,
        from_env: impl FnOnce() -> Result<Option<Storage>, ConfigError>,
    ) -> Result<Self, ConfigError> {
        let path = home.root().join(CONFIG_FILE);
        let document: Document = match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).map_err(|source| parse_failure(&path, &text, source))?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Document::default(),
            Err(source) => return Err(ConfigError::Read { path, source }),
        };

        let storage = match storage {
            Some(storage) => storage,
            None => match from_env()? {
                Some(storage) => storage,
                None => document.storage.into_storage()?,
            },
        };

        Ok(Self {
            storage,
            catalog: document.catalog.into_catalog()?,
            skills: SkillsConfig {
                instructions_only: document.skills.instructions_only.unwrap_or(false),
            },
            plugins: document.plugins.into_plugins()?,
            approvals: document.approvals.into_approvals()?,
            limits: document.limits.into_limits()?,
            mcp: document.mcp.into_mcp()?,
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
            mcp: self.mcp.clone(),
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
    if let Some(auth) = host_config_document(root)?.and_then(|document| document.auth) {
        return auth.into_auth(from_env);
    }
    if let Some(auth) = root_config_document(root)?.and_then(|document| document.auth) {
        return auth.into_auth(from_env);
    }

    Ok(AuthConfig::default())
}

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
    /// Resolves the deployment's OAuth clients, reading each secret from the
    /// environment variable the entry names.
    fn into_mcp(self) -> Result<McpConfig, ConfigError> {
        const MAX_OAUTH_CLIENTS: usize = 32;
        if self.oauth_clients.len() > MAX_OAUTH_CLIENTS {
            return Err(ConfigError::Invalid(format!(
                "mcp.oauth_clients names at most {MAX_OAUTH_CLIENTS} clients"
            )));
        }
        let mut clients = Vec::with_capacity(self.oauth_clients.len());
        let mut seen = std::collections::HashSet::with_capacity(self.oauth_clients.len());
        for (index, entry) in self.oauth_clients.into_iter().enumerate() {
            let url = entry.url.trim().to_owned();
            if !neha::record::McpServerAdded::valid_url(&url) {
                return Err(ConfigError::Invalid(format!(
                    "mcp.oauth_clients[{index}].url is an https address, or http on a loopback address"
                )));
            }
            if !seen.insert(url.clone()) {
                return Err(ConfigError::Invalid(format!(
                    "mcp.oauth_clients names `{url}` more than once"
                )));
            }
            let client_id = entry.client_id.trim().to_owned();
            if client_id.is_empty()
                || client_id.len() > 512
                || client_id.chars().any(char::is_control)
            {
                return Err(ConfigError::Invalid(format!(
                    "mcp.oauth_clients[{index}].client_id is 1 to 512 printable bytes"
                )));
            }
            let scopes = match entry.scopes {
                Some(scopes) => {
                    let scopes = scopes.trim().to_owned();
                    if scopes.is_empty()
                        || scopes.len() > 2048
                        || scopes.chars().any(char::is_control)
                    {
                        return Err(ConfigError::Invalid(format!(
                            "mcp.oauth_clients[{index}].scopes is 1 to 2048 printable bytes"
                        )));
                    }
                    Some(scopes)
                }
                None => None,
            };
            let client_secret = match entry.client_secret_env.as_deref() {
                Some(name) => {
                    let value = std::env::var(name).map_err(|_| {
                        ConfigError::Invalid(format!(
                            "mcp.oauth_clients[{index}].client_secret_env names `{name}`, which is not set"
                        ))
                    })?;
                    if value.is_empty() || value.chars().any(char::is_control) {
                        return Err(ConfigError::Invalid(format!(
                            "the client secret in `{name}` is empty or carries a control character"
                        )));
                    }
                    Some(value)
                }
                None => None,
            };
            let auth_method = match entry.auth_method {
                Some(method) => method,
                None if client_secret.is_some() => OAuthTokenAuthMethod::ClientSecretBasic,
                None => OAuthTokenAuthMethod::None,
            };
            if auth_method.presents_secret() && client_secret.is_none() {
                return Err(ConfigError::Invalid(format!(
                    "mcp.oauth_clients[{index}].auth_method presents a secret but no client_secret_env is set"
                )));
            }
            if auth_method == OAuthTokenAuthMethod::None && client_secret.is_some() {
                return Err(ConfigError::Invalid(format!(
                    "mcp.oauth_clients[{index}].auth_method is `none` but a client secret is configured"
                )));
            }
            clients.push(OAuthClientConfig {
                url,
                client_id,
                client_secret,
                auth_method,
                scopes,
                send_resource: entry.send_resource.unwrap_or(true),
            });
        }

        Ok(McpConfig {
            oauth_clients: clients,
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
}

/// The legacy root configuration; its storage section selects the store.
#[derive(Debug, Default, Deserialize)]
struct RootConfigDocument {
    #[serde(default)]
    storage: StorageSettings,
    #[serde(default)]
    auth: Option<AuthSettings>,
}

/// The `[plugins]` section.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginsSettings {
    sources: Option<Vec<String>>,
    indexes: Option<Vec<String>>,
    builtin_index: Option<bool>,
}

impl PluginsSettings {
    fn into_plugins(self) -> Result<PluginsConfig, ConfigError> {
        let sources = self.sources.unwrap_or_default();
        if sources.len() > 64 {
            return Err(ConfigError::Invalid(
                "plugins.sources names at most 64 sources".to_owned(),
            ));
        }
        for source in &sources {
            if source.is_empty() || source.len() > 512 || source.chars().any(char::is_control) {
                return Err(ConfigError::Invalid(
                    "a plugins.sources entry is 1 to 512 printable bytes".to_owned(),
                ));
            }
        }

        let indexes = self.indexes.unwrap_or_default();
        if indexes.len() > crate::package_index::MAX_INDEXES {
            return Err(ConfigError::Invalid(format!(
                "plugins.indexes names at most {} indexes",
                crate::package_index::MAX_INDEXES
            )));
        }
        // One parser decides what a base is, for the configuration and for
        // every fetch: a base the configuration stores is one the Space can
        // read, and the stored form is the one cache entries are keyed by.
        // Two spellings of one address are one index: the key decodes the
        // escapes that name the same byte, while the stored base keeps the
        // spelling its operator wrote for the fetch. Naming one index twice
        // would show it and its packages twice on Browse.
        let mut normalized = Vec::with_capacity(indexes.len());
        let mut seen = std::collections::HashSet::with_capacity(indexes.len());
        for index in indexes {
            let base = crate::package_index::parse_base(&index).map_err(|reason| {
                ConfigError::Invalid(format!("a plugins.indexes entry {reason}"))
            })?;
            if !seen.insert(crate::package_index::base_key(&base)) {
                return Err(ConfigError::Invalid(format!(
                    "plugins.indexes names `{base}` more than once"
                )));
            }
            normalized.push(base);
        }

        Ok(PluginsConfig {
            sources,
            indexes: normalized,
            builtin_index: self.builtin_index.unwrap_or(true),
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
                    "approvals.review_timeout must be a duration from 1 second to 30 seconds"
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
/// A review holds a Run, so the value is seconds from 1 through 30: a longer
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

    (1..=30)
        .contains(&amount)
        .then(|| Duration::from_secs(amount))
}

/// The `[limits]` section, before its duration is checked.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsSettings {
    unattended_expiry: Option<String>,
    run_wall_clock: Option<String>,
    run_max_actions: Option<u32>,
    standing_work_per_bot: Option<u32>,
    standing_work_concurrent: Option<u32>,
    standing_work_per_hour: Option<u32>,
    standing_work_wall_clock: Option<String>,
    standing_work_max_actions: Option<u32>,
    standing_work_auto_pause_failures: Option<u32>,
    max_thread_handoffs: Option<u32>,
    max_concurrent_subagents: Option<u32>,
    max_subagent_depth: Option<u32>,
    max_subagent_deliveries: Option<u32>,
    subagent_wall_clock: Option<String>,
    subagent_max_actions: Option<u32>,
}

impl LimitsSettings {
    fn into_limits(self) -> Result<LimitsConfig, ConfigError> {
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
        let standing_work_wall_clock = match self.standing_work_wall_clock {
            Some(text) => parse_unattended_expiry(&text).ok_or_else(|| {
                ConfigError::Invalid(
                    "limits.standing_work_wall_clock must be a duration from 1 minute to 30 days"
                        .to_owned(),
                )
            })?,
            None => default.standing_work_wall_clock,
        };
        let standing_work_per_bot = self
            .standing_work_per_bot
            .unwrap_or(default.standing_work_per_bot);
        let standing_work_concurrent = self
            .standing_work_concurrent
            .unwrap_or(default.standing_work_concurrent);
        let standing_work_per_hour = self
            .standing_work_per_hour
            .unwrap_or(default.standing_work_per_hour);
        let standing_work_max_actions = self
            .standing_work_max_actions
            .unwrap_or(default.standing_work_max_actions);
        let standing_work_auto_pause_failures = self
            .standing_work_auto_pause_failures
            .unwrap_or(default.standing_work_auto_pause_failures);
        let max_thread_handoffs = self
            .max_thread_handoffs
            .unwrap_or(default.max_thread_handoffs);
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
            ("standing_work_per_bot", standing_work_per_bot, 1_000),
            ("standing_work_concurrent", standing_work_concurrent, 100),
            ("standing_work_per_hour", standing_work_per_hour, 100_000),
            (
                "standing_work_max_actions",
                standing_work_max_actions,
                100_000,
            ),
            (
                "standing_work_auto_pause_failures",
                standing_work_auto_pause_failures,
                1_000,
            ),
            ("max_thread_handoffs", max_thread_handoffs, 32),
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
            unattended_expiry,
            run_wall_clock,
            run_max_actions,
            standing_work_per_bot,
            standing_work_concurrent,
            standing_work_per_hour,
            standing_work_wall_clock,
            standing_work_max_actions,
            standing_work_auto_pause_failures,
            max_thread_handoffs,
            max_concurrent_subagents,
            max_subagent_depth,
            max_subagent_deliveries,
            subagent_wall_clock,
            subagent_max_actions,
        })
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
