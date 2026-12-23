//! Gateway environment configuration.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

use ipnet::IpNet;
use neha::compute_pool::DEFAULT_COMPUTE_POOL;
use thiserror::Error;

/// A Gateway configuration value is invalid.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

/// Default PostgreSQL role for the restricted Cluster Gateway directory.
pub const DEFAULT_GATEWAY_ROLE: &str = "neha_gateway";

/// Default PostgreSQL role for Space/Host runtimes, which the Gateway role must differ from.
pub const DEFAULT_RUNTIME_ROLE: &str = "neha_runtime";

/// Default maximum pooled PostgreSQL connections for the Gateway directory.
pub const DEFAULT_MAX_CONNECTIONS: u32 = 4;

const MAX_PG_CONNECTIONS: u32 = 32;

/// Validated PostgreSQL directory settings for one Gateway process.
#[derive(Clone, PartialEq, Eq)]
pub struct GatewayDatabaseConfig {
    /// The PostgreSQL connection URL (`NEHA_DATABASE_URL`).
    pub url: String,
    /// The restricted PostgreSQL role the Gateway connects as (`NEHA_PG_GATEWAY_ROLE`).
    pub gateway_role: String,
    /// The runtime PostgreSQL role that `gateway_role` must differ from (`NEHA_PG_RUNTIME_ROLE`).
    pub runtime_role: String,
    /// Maximum pooled PostgreSQL connections (`NEHA_PG_MAX_CONNECTIONS`, `1..=32`).
    pub max_connections: u32,
}

impl std::fmt::Debug for GatewayDatabaseConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayDatabaseConfig")
            .field("url", &"<redacted>")
            .field("gateway_role", &self.gateway_role)
            .field("runtime_role", &self.runtime_role)
            .field("max_connections", &self.max_connections)
            .finish()
    }
}

impl GatewayDatabaseConfig {
    /// Builds a database configuration with the default Gateway and runtime
    /// roles and pool size.
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            gateway_role: DEFAULT_GATEWAY_ROLE.to_owned(),
            runtime_role: DEFAULT_RUNTIME_ROLE.to_owned(),
            max_connections: DEFAULT_MAX_CONNECTIONS,
        }
    }

    /// Reads and validates the Gateway PostgreSQL directory environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_raw(
            optional("NEHA_DATABASE_URL")?,
            optional("NEHA_PG_GATEWAY_ROLE")?,
            optional("NEHA_PG_RUNTIME_ROLE")?,
            optional("NEHA_PG_MAX_CONNECTIONS")?,
        )
    }

    fn from_raw(
        url: Option<String>,
        gateway_role: Option<String>,
        runtime_role: Option<String>,
        max_connections: Option<String>,
    ) -> Result<Self, ConfigError> {
        let url = url
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                ConfigError("NEHA_DATABASE_URL is required for the Gateway".to_owned())
            })?;
        let gateway_role = gateway_role
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_GATEWAY_ROLE.to_owned());
        let runtime_role = runtime_role
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_RUNTIME_ROLE.to_owned());
        let max_connections = max_connections
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_MAX_CONNECTIONS)
            .clamp(1, MAX_PG_CONNECTIONS);
        let config = Self {
            url,
            gateway_role,
            runtime_role,
            max_connections,
        };
        config.validate()?;
        Ok(config)
    }

    /// Validates URL presence, Gateway SQL identifier syntax, and role separation.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.url.trim().is_empty() {
            return Err(ConfigError(
                "NEHA_DATABASE_URL is required for the Gateway".to_owned(),
            ));
        }
        if !is_simple_sql_identifier(&self.gateway_role) {
            return Err(ConfigError(
                "NEHA_PG_GATEWAY_ROLE must be a simple SQL identifier".to_owned(),
            ));
        }
        if self.gateway_role == self.runtime_role {
            return Err(ConfigError(
                "NEHA_PG_GATEWAY_ROLE must differ from NEHA_PG_RUNTIME_ROLE".to_owned(),
            ));
        }
        Ok(())
    }

    /// Returns the pool size bounded to `1..=32`, substituting the default when zero.
    #[must_use]
    pub const fn effective_max_connections(&self) -> u32 {
        if self.max_connections == 0 {
            DEFAULT_MAX_CONNECTIONS
        } else if self.max_connections > MAX_PG_CONNECTIONS {
            MAX_PG_CONNECTIONS
        } else {
            self.max_connections
        }
    }
}

/// One validated remote compute-pool Gateway endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolGatewayUrl {
    /// The URL scheme: `http` or `https`.
    pub scheme: String,
    /// The upstream authority (`host` or `host:port`).
    pub authority: String,
}

impl PoolGatewayUrl {
    /// Parses one `http(s)://host[:port]` endpoint with no path or query.
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        let uri: axum::http::Uri = value
            .parse()
            .map_err(|_| ConfigError(format!("invalid compute-pool Gateway URL {value}")))?;
        let parts = uri.into_parts();
        let scheme = match parts.scheme.as_ref().map(|scheme| scheme.as_str()) {
            Some(scheme @ ("http" | "https")) => scheme.to_owned(),
            _ => {
                return Err(ConfigError(format!(
                    "compute-pool Gateway URL {value} must use http:// or https://"
                )));
            }
        };
        let Some(authority) = parts.authority else {
            return Err(ConfigError(format!(
                "compute-pool Gateway URL {value} must have an authority"
            )));
        };
        if authority.as_str().contains('@') {
            return Err(ConfigError(format!(
                "compute-pool Gateway URL {value} must not carry userinfo"
            )));
        }
        let path = parts
            .path_and_query
            .as_ref()
            .map_or("", |value| value.as_str());
        if !matches!(path, "" | "/") {
            return Err(ConfigError(format!(
                "compute-pool Gateway URL {value} must not carry a path or query"
            )));
        }
        Ok(Self {
            scheme,
            authority: authority.as_str().to_owned(),
        })
    }
}

/// The validated settings of one Gateway listener.
#[derive(Clone)]
pub struct Config {
    /// The public bare host name.
    pub domain: String,
    /// Root-domain HTTP upstream authorities.
    pub root_upstreams: Vec<String>,
    /// The default Space address that enables SingleOrigin root routing.
    ///
    /// The Gateway reads this mode from its deployment configuration, never from
    /// a request header. The Space id and Owner still come from the Directory.
    pub single_space_address: Option<String>,
    /// The dedicated cookie-less origin public Page snapshots are served from.
    ///
    /// Read from `NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN`, falling back to the shared
    /// `NEHA_PUBLIC_PAGES_ORIGIN`. A Gateway without one never serves a public
    /// snapshot host. The origin must lie outside the deployment domain and its
    /// Space wildcard, so public Pages never share cookies with a Space.
    pub public_pages_origin: Option<String>,
    /// Compute pools whose Pod IPs this Gateway can reach directly.
    pub local_compute_pools: Vec<String>,
    /// Remote compute-pool Gateway endpoints keyed by compute pool name.
    ///
    /// A pool may list multiple endpoints; requests rotate through them in
    /// configuration order without cross-endpoint retries.
    pub compute_pool_gateways: HashMap<String, Vec<PoolGatewayUrl>>,
    /// Whether this Gateway serves only compute-pool traffic with no Host root.
    pub pool_only: bool,
    /// Whether unknown hosts in Subdomain mode may route to Operator-configured
    /// custom Space domains (`NEHA_ALLOW_CUSTOM_SPACE_DOMAINS`).
    pub allow_custom_space_domains: bool,
    /// The HMAC credential shared with Space Pods.
    pub secret: Vec<u8>,
    /// CIDRs whose forwarded headers the Gateway believes.
    pub trusted_proxies: Vec<IpNet>,
    /// The backend TCP connect timeout.
    pub connect_timeout: Duration,
    /// How long a cold-wake request to a Space Pod may take before the
    /// Gateway fails the request and retries another Pod.
    pub cold_wake_timeout: Duration,
    /// The maximum wait for upstream response headers after request progress stops.
    pub response_header_timeout: Duration,
    /// The Cluster directory refresh interval.
    pub refresh_interval: Duration,
    /// The upgraded connection idle timeout.
    pub websocket_idle_timeout: Duration,
    /// Unknown-subdomain requests allowed per source and host window.
    pub unknown_rate_limit: u32,
    /// The unknown-subdomain rate-limit window.
    pub unknown_rate_window: Duration,
}

impl Config {
    /// Reads and validates the Gateway environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        let domain = neha::routing::normalize_domain(&required("NEHA_DOMAIN")?);
        validate_domain(&domain)?;
        let root_upstreams = match optional("NEHA_GATEWAY_ROOT_UPSTREAMS")? {
            Some(value) => value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(validate_upstream)
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
        };
        let single_space_address = optional("NEHA_GATEWAY_SINGLE_SPACE_ADDRESS")?;
        if let Some(address) = &single_space_address {
            validate_address(address)?;
        }
        let pool_only = parse_pool_only(optional("NEHA_GATEWAY_POOL_ONLY")?.as_deref())?;
        let allow_custom_space_domains = parse_bool_flag(
            "NEHA_ALLOW_CUSTOM_SPACE_DOMAINS",
            optional("NEHA_ALLOW_CUSTOM_SPACE_DOMAINS")?.as_deref(),
        )? && single_space_address.is_none();
        validate_topology(&root_upstreams, single_space_address.as_deref(), pool_only)?;
        let public_pages_origin = parse_public_pages_origin(
            optional("NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN")?.as_deref(),
            optional("NEHA_PUBLIC_PAGES_ORIGIN")?.as_deref(),
            &domain,
            single_space_address.is_none(),
        )?;
        let local_compute_pools =
            parse_local_compute_pools(optional("NEHA_LOCAL_COMPUTE_POOLS")?.as_deref())?;
        let compute_pool_gateways = parse_compute_pool_gateways(
            optional("NEHA_COMPUTE_POOL_GATEWAYS")?.as_deref(),
            &local_compute_pools,
        )?;
        let secret = std::env::var("NEHA_GATEWAY_SECRET")
            .map_err(|_| ConfigError("NEHA_GATEWAY_SECRET is required".to_owned()))?
            .into_bytes();
        if secret.is_empty() {
            return Err(ConfigError(
                "NEHA_GATEWAY_SECRET must not be empty".to_owned(),
            ));
        }
        let trusted = optional("NEHA_GATEWAY_TRUSTED_PROXIES")?
            .or(optional("NEHA_TRUSTED_PROXIES")?)
            .unwrap_or_default();
        let mut trusted_proxies = Vec::new();
        for entry in trusted.split(',').map(str::trim).filter(|v| !v.is_empty()) {
            let network = entry.parse::<IpNet>().map_err(|_| {
                ConfigError(format!(
                    "Gateway trusted proxy {entry} must be an IP address or CIDR, not a hostname"
                ))
            })?;
            trusted_proxies.push(network);
        }
        let connect_timeout =
            duration_millis_env("NEHA_GATEWAY_CONNECT_TIMEOUT_MS", 750, 500, 1_000)?;
        let cold_wake_timeout =
            duration_millis_env("NEHA_GATEWAY_COLD_WAKE_TIMEOUT_MS", 2_000, 100, 30_000)?;
        let response_header_timeout = parse_response_header_timeout(
            optional("NEHA_GATEWAY_RESPONSE_HEADER_TIMEOUT_SECONDS")?.as_deref(),
        )?;
        let refresh_interval = duration_millis_env("NEHA_GATEWAY_REFRESH_MS", 1_000, 1_000, 2_000)?;
        let websocket_idle_timeout =
            duration_env("NEHA_GATEWAY_WS_IDLE_SECONDS", 300, 300, 86_400)?;
        let unknown_rate_limit = integer_env("NEHA_GATEWAY_UNKNOWN_RATE_LIMIT", 20_u32, 1, 10_000)?;
        let unknown_rate_window =
            duration_env("NEHA_GATEWAY_UNKNOWN_RATE_WINDOW_SECONDS", 10, 1, 300)?;
        Ok(Self {
            domain,
            root_upstreams,
            single_space_address,
            public_pages_origin,
            local_compute_pools,
            compute_pool_gateways,
            pool_only,
            allow_custom_space_domains,
            secret,
            trusted_proxies,
            connect_timeout,
            cold_wake_timeout,
            response_header_timeout,
            refresh_interval,
            websocket_idle_timeout,
            unknown_rate_limit,
            unknown_rate_window,
        })
    }

    /// Reads and validates both the Gateway listener and PostgreSQL directory environment.
    pub fn from_env_with_database() -> Result<(Self, GatewayDatabaseConfig), ConfigError> {
        Ok((Self::from_env()?, GatewayDatabaseConfig::from_env()?))
    }
}

fn required(name: &str) -> Result<String, ConfigError> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ConfigError(format!("{name} is required")))
}

fn optional(name: &str) -> Result<Option<String>, ConfigError> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Ok(Some(value.trim().to_owned())),
        Ok(_) | Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(ConfigError(format!("{name} is not usable: {error}"))),
    }
}

fn parse_pool_only(raw: Option<&str>) -> Result<bool, ConfigError> {
    parse_bool_flag("NEHA_GATEWAY_POOL_ONLY", raw)
}

fn parse_bool_flag(name: &str, raw: Option<&str>) -> Result<bool, ConfigError> {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        None | Some("0") | Some("false") => Ok(false),
        Some("1") | Some("true") => Ok(true),
        Some(_) => Err(ConfigError(format!("{name} must be 1, true, 0, or false"))),
    }
}

fn validate_topology(
    root_upstreams: &[String],
    single_space_address: Option<&str>,
    pool_only: bool,
) -> Result<(), ConfigError> {
    if pool_only && single_space_address.is_some() {
        return Err(ConfigError(
            "NEHA_GATEWAY_POOL_ONLY cannot be combined with NEHA_GATEWAY_SINGLE_SPACE_ADDRESS"
                .to_owned(),
        ));
    }
    if root_upstreams.is_empty() && !pool_only {
        return Err(ConfigError(
            "NEHA_GATEWAY_ROOT_UPSTREAMS is required for the Control Plane".to_owned(),
        ));
    }
    Ok(())
}

/// Chooses and validates the Gateway's public Pages origin.
///
/// `NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN` wins over the shared
/// `NEHA_PUBLIC_PAGES_ORIGIN`. `space_subdomains` is true when Spaces answer
/// on `<address>.<domain>`, so the whole wildcard belongs to signed-in Space
/// hosts and the public origin must stay outside it as well as the root domain.
fn parse_public_pages_origin(
    gateway: Option<&str>,
    shared: Option<&str>,
    domain: &str,
    space_subdomains: bool,
) -> Result<Option<String>, ConfigError> {
    let selected = gateway
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| ("NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN", value))
        .or_else(|| {
            shared
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(|value| ("NEHA_PUBLIC_PAGES_ORIGIN", value))
        });
    let Some((name, raw)) = selected else {
        return Ok(None);
    };
    let origin = neha::config::PublicPagesConfig::parse_origin(raw)
        .map_err(|detail| ConfigError(format!("{name} {detail}")))?;
    neha::config::PublicPagesConfig::check_origin_isolation(&origin, domain, space_subdomains)
        .map_err(ConfigError)?;
    Ok(Some(origin))
}

fn validate_compute_pool_name(value: &str) -> Result<(), ConfigError> {
    if !neha::compute_pool::valid_compute_pool(value) {
        return Err(ConfigError(format!(
            "compute pool name {value:?} must match [a-z0-9][a-z0-9-]{{0,31}}"
        )));
    }
    Ok(())
}

fn parse_local_compute_pools(raw: Option<&str>) -> Result<Vec<String>, ConfigError> {
    let Some(raw) = raw else {
        return Ok(vec![DEFAULT_COMPUTE_POOL.to_owned()]);
    };
    let mut pools = Vec::new();
    for entry in raw
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        validate_compute_pool_name(entry).map_err(|_| {
            ConfigError(format!(
                "NEHA_LOCAL_COMPUTE_POOLS entry {entry:?} must match [a-z0-9][a-z0-9-]{{0,31}}"
            ))
        })?;
        if pools.iter().any(|pool| pool == entry) {
            return Err(ConfigError(format!(
                "NEHA_LOCAL_COMPUTE_POOLS lists {entry} more than once"
            )));
        }
        pools.push(entry.to_owned());
    }
    if pools.is_empty() {
        return Err(ConfigError(
            "NEHA_LOCAL_COMPUTE_POOLS must list at least one compute pool".to_owned(),
        ));
    }
    Ok(pools)
}

/// Parses `<pool>=<http(s)://url>` entries separated by commas.
///
/// Repeating a pool name appends another endpoint to that pool in order, so
/// `pool-b=https://a,pool-b=https://b` load-balances across both endpoints.
fn parse_compute_pool_gateways(
    raw: Option<&str>,
    local_compute_pools: &[String],
) -> Result<HashMap<String, Vec<PoolGatewayUrl>>, ConfigError> {
    let mut gateways: HashMap<String, Vec<PoolGatewayUrl>> = HashMap::new();
    let Some(raw) = raw else {
        return Ok(gateways);
    };
    for entry in raw
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let Some((pool, url)) = entry.split_once('=') else {
            return Err(ConfigError(format!(
                "NEHA_COMPUTE_POOL_GATEWAYS entry {entry:?} must be <pool>=<http(s)://host[:port]>"
            )));
        };
        let pool = pool.trim();
        let url = url.trim();
        validate_compute_pool_name(pool).map_err(|_| {
            ConfigError(format!(
                "NEHA_COMPUTE_POOL_GATEWAYS compute pool {pool:?} must match [a-z0-9][a-z0-9-]{{0,31}}"
            ))
        })?;
        if local_compute_pools.iter().any(|local| local == pool) {
            return Err(ConfigError(format!(
                "NEHA_COMPUTE_POOL_GATEWAYS must not name local compute pool {pool}"
            )));
        }
        let endpoint = PoolGatewayUrl::parse(url).map_err(|_| {
            ConfigError(format!(
                "NEHA_COMPUTE_POOL_GATEWAYS URL {url:?} must be an http:// or https:// authority with no path"
            ))
        })?;
        let urls = gateways.entry(pool.to_owned()).or_default();
        if urls.contains(&endpoint) {
            return Err(ConfigError(format!(
                "NEHA_COMPUTE_POOL_GATEWAYS lists {url} more than once for compute pool {pool}"
            )));
        }
        urls.push(endpoint);
    }
    Ok(gateways)
}

fn parse_integer<T: std::str::FromStr + PartialOrd>(
    name: &str,
    raw: Option<&str>,
    default: T,
    minimum: T,
    maximum: T,
) -> Result<T, ConfigError> {
    let Some(value) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(default);
    };
    let parsed = value
        .parse::<T>()
        .map_err(|_| ConfigError(format!("{name} must be an integer")))?;
    if parsed < minimum || parsed > maximum {
        return Err(ConfigError(format!(
            "{name} is outside its supported range"
        )));
    }
    Ok(parsed)
}

fn integer_env<T: std::str::FromStr + PartialOrd>(
    name: &str,
    default: T,
    minimum: T,
    maximum: T,
) -> Result<T, ConfigError> {
    parse_integer(name, optional(name)?.as_deref(), default, minimum, maximum)
}

fn duration_env(
    name: &str,
    default_seconds: u64,
    minimum_seconds: u64,
    maximum_seconds: u64,
) -> Result<Duration, ConfigError> {
    let seconds = integer_env(name, default_seconds, minimum_seconds, maximum_seconds)?;
    Ok(Duration::from_secs(seconds))
}

/// Parses `NEHA_GATEWAY_RESPONSE_HEADER_TIMEOUT_SECONDS`.
///
/// The 2-second minimum strictly exceeds the 1-second maximum connect timeout
/// so a dead peer's connect timeout is never masked as a 504 header timeout.
fn parse_response_header_timeout(raw: Option<&str>) -> Result<Duration, ConfigError> {
    let seconds = parse_integer(
        "NEHA_GATEWAY_RESPONSE_HEADER_TIMEOUT_SECONDS",
        raw,
        30,
        2,
        600,
    )?;
    Ok(Duration::from_secs(seconds))
}

fn duration_millis_env(
    name: &str,
    default_millis: u64,
    minimum_millis: u64,
    maximum_millis: u64,
) -> Result<Duration, ConfigError> {
    let millis = integer_env(name, default_millis, minimum_millis, maximum_millis)?;
    Ok(Duration::from_millis(millis))
}

fn validate_domain(domain: &str) -> Result<(), ConfigError> {
    let valid = !domain.is_empty()
        && domain.len() <= 253
        && domain.split('.').all(neha::routing::valid_subdomain_label);
    if !valid {
        return Err(ConfigError(
            "NEHA_DOMAIN must be a bare public host name".to_owned(),
        ));
    }
    Ok(())
}

const RESERVED_PG_PSEUDO_ROLES: [&str; 6] = [
    "public",
    "none",
    "current_user",
    "session_user",
    "current_role",
    "user",
];

fn is_simple_sql_identifier(value: &str) -> bool {
    !value.is_empty()
        && !RESERVED_PG_PSEUDO_ROLES
            .iter()
            .any(|reserved| value.eq_ignore_ascii_case(reserved))
        && value.bytes().enumerate().all(|(index, byte)| {
            if index == 0 {
                byte.is_ascii_alphabetic() || byte == b'_'
            } else {
                byte.is_ascii_alphanumeric() || byte == b'_'
            }
        })
}

fn validate_address(address: &str) -> Result<(), ConfigError> {
    if !neha::cluster::valid_space_address(address) {
        return Err(ConfigError(
            "NEHA_GATEWAY_SINGLE_SPACE_ADDRESS must be one Space address".to_owned(),
        ));
    }
    Ok(())
}

fn validate_upstream(value: &str) -> Result<String, ConfigError> {
    let uri: axum::http::Uri = value
        .parse()
        .map_err(|_| ConfigError(format!("invalid Gateway upstream {value}")))?;
    let parts = uri.into_parts();
    let path = parts
        .path_and_query
        .as_ref()
        .map_or("", |value| value.as_str());
    if parts.scheme.as_ref() != Some(&axum::http::uri::Scheme::HTTP)
        || parts.authority.is_none()
        || !matches!(path, "" | "/")
        || parts
            .authority
            .as_ref()
            .is_some_and(|authority| authority.as_str().contains('@'))
    {
        return Err(ConfigError(format!(
            "Gateway upstream {value} must be an http:// authority with no path"
        )));
    }
    Ok(parts.authority.expect("checked above").as_str().to_owned())
}

/// Returns whether one peer is a configured trusted proxy.
#[must_use]
pub fn trusted_peer(config: &Config, peer: IpAddr) -> bool {
    let peer = canonical(peer);
    config
        .trusted_proxies
        .iter()
        .any(|network| network.contains(&peer))
}

/// Maps an IPv4-mapped IPv6 address to the IPv4 address it names.
#[must_use]
pub fn canonical(address: IpAddr) -> IpAddr {
    neha::cluster::canonical_ip(address)
}

/// Parses the final client address from one forwarded field.
#[must_use]
pub fn forwarded_address(value: &str) -> Option<IpAddr> {
    let last = value.split(',').next_back()?.trim();
    let last = last
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(last);
    let last = last
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(last);
    last.parse::<IpAddr>().ok().map(canonical)
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_GATEWAY_ROLE, DEFAULT_MAX_CONNECTIONS, DEFAULT_RUNTIME_ROLE, GatewayDatabaseConfig,
        PoolGatewayUrl, parse_compute_pool_gateways, parse_local_compute_pools, parse_pool_only,
        parse_public_pages_origin, parse_response_header_timeout, validate_compute_pool_name,
        validate_topology, validate_upstream,
    };
    use neha::compute_pool::{COMPUTE_POOL_MAX_LEN, DEFAULT_COMPUTE_POOL, valid_compute_pool};

    #[test]
    fn response_header_timeout_validates_defaults_and_bounds() {
        assert_eq!(
            parse_response_header_timeout(None).unwrap(),
            std::time::Duration::from_secs(30)
        );
        assert_eq!(
            parse_response_header_timeout(Some("2")).unwrap(),
            std::time::Duration::from_secs(2)
        );
        assert_eq!(
            parse_response_header_timeout(Some("600")).unwrap(),
            std::time::Duration::from_secs(600)
        );
        for invalid in ["0", "1", "601", "-5", "abc"] {
            assert!(
                parse_response_header_timeout(Some(invalid)).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn root_upstreams_are_http_authorities_without_a_path() {
        assert_eq!(
            validate_upstream("http://127.0.0.1:1").unwrap(),
            "127.0.0.1:1"
        );
        assert_eq!(
            validate_upstream("http://neha-host.neha-system.svc.cluster.local:7337").unwrap(),
            "neha-host.neha-system.svc.cluster.local:7337"
        );
        for value in [
            "https://neha-host:7337",
            "http://neha-host:7337/api",
            "http://user@neha-host:7337",
            "neha-host:7337",
        ] {
            assert!(validate_upstream(value).is_err(), "{value}");
        }
    }

    #[test]
    fn a_gateway_public_pages_origin_is_validated_against_its_deployment_namespace() {
        // Unset or blank on both variables keeps public Pages off.
        assert_eq!(
            parse_public_pages_origin(None, None, "neha.example", false).unwrap(),
            None
        );
        assert_eq!(
            parse_public_pages_origin(Some(" "), Some(""), "neha.example", false).unwrap(),
            None
        );
        // The Gateway variable wins over the shared deployment variable.
        assert_eq!(
            parse_public_pages_origin(
                Some(" https://pages.example.net/ "),
                Some("https://other.example.net"),
                "neha.example",
                false,
            )
            .unwrap()
            .as_deref(),
            Some("https://pages.example.net")
        );
        assert_eq!(
            parse_public_pages_origin(
                None,
                Some("https://pages.example.net"),
                "neha.example",
                true
            )
            .unwrap()
            .as_deref(),
            Some("https://pages.example.net")
        );
        // The root domain is reserved in both topologies; a Subdomain
        // deployment also reserves every `<address>.<domain>` Space host.
        for space_subdomains in [false, true] {
            assert!(
                parse_public_pages_origin(
                    Some("https://neha.example"),
                    None,
                    "neha.example",
                    space_subdomains,
                )
                .is_err(),
                "the root domain is refused (space_subdomains={space_subdomains})"
            );
        }
        for origin in ["https://team.neha.example", "https://a.b.neha.example:8443"] {
            assert!(
                parse_public_pages_origin(Some(origin), None, "neha.example", true).is_err(),
                "{origin} must stay outside the Space wildcard"
            );
        }
        assert!(
            parse_public_pages_origin(
                Some("https://pages.neha.example"),
                None,
                "neha.example",
                false
            )
            .is_ok(),
            "SingleOrigin has no Space wildcard"
        );
        // A malformed origin names its variable and follows the same http
        // loopback rule as a Space's public origin.
        for (gateway, shared, expected) in [
            (
                Some("https://neha.example/path"),
                None,
                "NEHA_GATEWAY_PUBLIC_PAGES_ORIGIN",
            ),
            (
                None,
                Some("http://pages.example"),
                "NEHA_PUBLIC_PAGES_ORIGIN",
            ),
        ] {
            let error =
                parse_public_pages_origin(gateway, shared, "neha.example", false).unwrap_err();
            assert!(
                error.to_string().contains(expected),
                "{error} must name {expected}"
            );
        }
    }

    #[test]
    fn compute_pool_environment_defaults_and_validates_pool_names() {
        assert_eq!(
            parse_local_compute_pools(None).unwrap(),
            vec![DEFAULT_COMPUTE_POOL.to_owned()]
        );
        assert_eq!(
            parse_local_compute_pools(Some("pool-a, pool-b")).unwrap(),
            vec!["pool-a".to_owned(), "pool-b".to_owned()]
        );
        for invalid in ["Pool-A", "-pool", "pool_1", "pool-a,pool-a", ","] {
            assert!(
                parse_local_compute_pools(Some(invalid)).is_err(),
                "{invalid}"
            );
        }
        assert!(
            parse_local_compute_pools(Some(&"a".repeat(COMPUTE_POOL_MAX_LEN))).is_ok(),
            "the canonical maximum length is accepted"
        );
        assert!(
            parse_local_compute_pools(Some(&"a".repeat(COMPUTE_POOL_MAX_LEN + 1))).is_err(),
            "one byte over the canonical maximum length is rejected"
        );
        for value in [
            "a", "0", "pool-1", "a-", "a--b", "A", "_", "a_b", "-a", "a/b", "",
        ] {
            assert_eq!(
                validate_compute_pool_name(value).is_ok(),
                valid_compute_pool(value),
                "{value:?} must follow the canonical compute-pool contract"
            );
        }

        assert!(!parse_pool_only(None).unwrap());
        for disabled in ["0", "false", "FALSE"] {
            assert!(!parse_pool_only(Some(disabled)).unwrap(), "{disabled}");
        }
        for enabled in ["1", "true", "TRUE"] {
            assert!(parse_pool_only(Some(enabled)).unwrap(), "{enabled}");
        }
        for invalid in ["yes", "2", "on"] {
            assert!(parse_pool_only(Some(invalid)).is_err(), "{invalid}");
        }

        assert!(validate_topology(&[], None, true).is_ok());
        assert!(validate_topology(&[], None, false).is_err());
        assert!(validate_topology(&["host:7337".to_owned()], Some("default"), true).is_err());
        assert!(validate_topology(&["host:7337".to_owned()], Some("default"), false).is_ok());
    }

    #[test]
    fn compute_pool_gateways_merge_repeated_pools_and_reject_bad_entries() {
        let local = vec!["pool-a".to_owned()];
        assert!(
            parse_compute_pool_gateways(None, &local)
                .unwrap()
                .is_empty()
        );
        let parsed = parse_compute_pool_gateways(
            Some(
                "pool-b=https://a.internal:8443, pool-b=https://b.internal:8443, pool-c=http://10.0.0.5:7337,",
            ),
            &local,
        )
        .unwrap();
        assert_eq!(
            parsed["pool-b"],
            vec![
                PoolGatewayUrl {
                    scheme: "https".to_owned(),
                    authority: "a.internal:8443".to_owned(),
                },
                PoolGatewayUrl {
                    scheme: "https".to_owned(),
                    authority: "b.internal:8443".to_owned(),
                },
            ]
        );
        assert_eq!(
            parsed["pool-c"],
            vec![PoolGatewayUrl {
                scheme: "http".to_owned(),
                authority: "10.0.0.5:7337".to_owned(),
            }]
        );
        for invalid in [
            "pool-b",
            "pool-b=",
            "=https://a",
            "Pool-B=https://a",
            "pool-b=a.internal:8443",
            "pool-b=ftp://a.internal",
            "pool-b=https://a.internal/path",
            "pool-b=https://user@a.internal",
            "pool-b=https://a.internal?x=1",
            "pool-b=https://a.internal,pool-b=https://a.internal",
            "pool-a=https://a.internal",
        ] {
            assert!(
                parse_compute_pool_gateways(Some(invalid), &local).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn database_config_applies_defaults_clamps_pool_and_validates_roles() {
        let default = GatewayDatabaseConfig::from_raw(
            Some("  postgres://neha_gateway@db/neha  ".to_owned()),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(default.url, "postgres://neha_gateway@db/neha");
        assert_eq!(default.gateway_role, DEFAULT_GATEWAY_ROLE);
        assert_eq!(default.runtime_role, DEFAULT_RUNTIME_ROLE);
        assert_eq!(default.max_connections, DEFAULT_MAX_CONNECTIONS);

        let clamped = GatewayDatabaseConfig::from_raw(
            Some("postgres://neha_gateway@db/neha".to_owned()),
            Some("custom_gw".to_owned()),
            Some("custom_rt".to_owned()),
            Some("99".to_owned()),
        )
        .unwrap();
        assert_eq!(clamped.gateway_role, "custom_gw");
        assert_eq!(clamped.runtime_role, "custom_rt");
        assert_eq!(clamped.max_connections, 32);

        for fallback in ["0", "abc", ""] {
            let parsed = GatewayDatabaseConfig::from_raw(
                Some("postgres://neha_gateway@db/neha".to_owned()),
                None,
                None,
                Some(fallback.to_owned()),
            )
            .unwrap();
            assert_eq!(parsed.max_connections, DEFAULT_MAX_CONNECTIONS);
        }

        // Missing or blank URL is refused.
        for missing in [None, Some("   ".to_owned())] {
            let err = GatewayDatabaseConfig::from_raw(missing, None, None, None).unwrap_err();
            assert!(err.0.contains("NEHA_DATABASE_URL"), "{err}");
        }
        // Invalid SQL identifier or reserved PostgreSQL pseudo-role is refused.
        for bad_role in [
            "1bad",
            "gw-role",
            "gw;drop",
            "public",
            "PUBLIC",
            "none",
            "None",
            "current_user",
            "CURRENT_USER",
            "session_user",
            "SESSION_USER",
            "current_role",
            "CURRENT_ROLE",
            "user",
            "USER",
        ] {
            let err = GatewayDatabaseConfig::from_raw(
                Some("postgres://db/neha".to_owned()),
                Some(bad_role.to_owned()),
                None,
                None,
            )
            .unwrap_err();
            assert!(err.0.contains("NEHA_PG_GATEWAY_ROLE"), "{bad_role}: {err}");
        }
        // Gateway and runtime roles must differ.
        let err = GatewayDatabaseConfig::from_raw(
            Some("postgres://db/neha".to_owned()),
            Some("neha_runtime".to_owned()),
            Some("neha_runtime".to_owned()),
            None,
        )
        .unwrap_err();
        assert!(err.0.contains("NEHA_PG_RUNTIME_ROLE"), "{err}");
    }
}
