//! Gateway environment configuration.

use std::net::IpAddr;
use std::time::Duration;

use ipnet::IpNet;
use thiserror::Error;

/// A Gateway configuration value is invalid.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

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
    /// a request header. The Space id and Owner still come from each Directory
    /// snapshot.
    pub single_space_address: Option<String>,
    /// The HMAC credential shared with Space Pods.
    pub secret: Vec<u8>,
    /// CIDRs whose forwarded headers the Gateway believes.
    pub trusted_proxies: Vec<IpNet>,
    /// The backend TCP connect timeout.
    pub connect_timeout: Duration,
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
        let domain = normalize_domain(&required("NEHA_DOMAIN")?);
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
        if root_upstreams.is_empty() {
            return Err(ConfigError(
                "NEHA_GATEWAY_ROOT_UPSTREAMS is required for the Control Plane".to_owned(),
            ));
        }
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
            secret,
            trusted_proxies,
            connect_timeout,
            response_header_timeout,
            refresh_interval,
            websocket_idle_timeout,
            unknown_rate_limit,
            unknown_rate_window,
        })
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
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.as_bytes()[0].is_ascii_alphanumeric()
                && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
    if !valid {
        return Err(ConfigError(
            "NEHA_DOMAIN must be a bare public host name".to_owned(),
        ));
    }
    Ok(())
}

/// Normalizes a public host for case-insensitive routing.
pub(crate) fn normalize_domain(domain: &str) -> String {
    domain.trim_end_matches('.').to_ascii_lowercase()
}

fn validate_address(address: &str) -> Result<(), ConfigError> {
    let valid = (3..=48).contains(&address.len())
        && address.as_bytes()[0].is_ascii_alphanumeric()
        && address.as_bytes()[address.len() - 1].is_ascii_alphanumeric()
        && address
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !address.contains("--");
    if !valid {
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
    match address {
        IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map_or(IpAddr::V6(address), IpAddr::V4),
        IpAddr::V4(address) => IpAddr::V4(address),
    }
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
    use super::normalize_domain;
    use super::parse_response_header_timeout;
    use super::validate_upstream;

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
    fn the_public_domain_is_case_insensitive() {
        assert_eq!(normalize_domain("Neha.Example."), "neha.example");
    }
}
