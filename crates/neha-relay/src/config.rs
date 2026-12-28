//! Relay server configuration, invite tokens, and the `tokens.toml` store.
//!
//! `relay.toml` supplies the baseline and `NEHA_RELAY_*` environment variables
//! override it. A single operator token is the two-line self-hosted path; a
//! `tokens.toml` file adds labels and per-token tunnel limits. The server
//! refreshes it in the background and publishes an immutable in-memory
//! snapshot, so request handlers never perform filesystem I/O.

use std::collections::HashSet;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use data_encoding::HEXLOWER;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use thiserror::Error;

/// The public listener used when neither the file nor the environment sets one.
pub const DEFAULT_LISTEN: &str = "0.0.0.0:8080";
/// The internal listener used when neither the file nor the environment sets one.
pub const DEFAULT_INTERNAL_LISTEN: &str = "127.0.0.1:8081";
/// The default global tunnel cap.
pub const DEFAULT_MAX_TUNNELS: usize = 1024;
/// The default per-tunnel stream cap.
pub const DEFAULT_MAX_STREAMS_PER_TUNNEL: usize = 64;
/// The default hourly bytes cap per visitor address, in MiB.
pub const DEFAULT_MAX_MB_PER_ADDRESS_PER_HOUR: u64 = 512;
/// The per-token tunnel cap for a token that does not name one.
pub const DEFAULT_MAX_ACTIVE_TUNNELS: usize = 2;

/// A configuration value that cannot be used.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// The `relay.toml` file could not be read or parsed.
    #[error("the relay configuration cannot be read: {0}")]
    Io(String),
    /// A configuration value was invalid.
    #[error("invalid relay configuration: {0}")]
    Invalid(String),
    /// The token store could not be read or parsed.
    #[error("the tokens file cannot be used: {0}")]
    Tokens(String),
}

/// Whether a tunnel must present an invite token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// Invite tokens are required.
    Token,
    /// No token is required; only for local or trusted-network testing.
    Off,
}

impl AuthMode {
    /// Parses `token` or `off`.
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "token" => Ok(Self::Token),
            "off" => Ok(Self::Off),
            other => Err(ConfigError::Invalid(format!(
                "auth.mode must be \"token\" or \"off\", got {other:?}"
            ))),
        }
    }

    /// The stable name `/v1/auth-info` publishes.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Token => "token",
            Self::Off => "off",
        }
    }
}

/// The public relay domain and its optional explicit port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Domain {
    host: String,
    port: Option<u16>,
}

impl Domain {
    /// Parses one `host[:port]` relay domain.
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        let raw = value.trim().trim_end_matches('.');
        if raw.is_empty() {
            return Err(ConfigError::Invalid("the relay domain is empty".to_owned()));
        }
        if raw.contains("://") || raw.contains('/') || raw.contains('?') || raw.contains('#') {
            return Err(ConfigError::Invalid(
                "the relay domain is a host[:port], not a URL or path".to_owned(),
            ));
        }
        let (host, port) = split_host_port(raw)
            .ok_or_else(|| ConfigError::Invalid(format!("invalid relay domain {value:?}")))?;
        let host = host.to_ascii_lowercase();
        if host.parse::<IpAddr>().is_ok() {
            return Err(ConfigError::Invalid(format!(
                "the relay domain {value:?} must name a DNS host, not an IP address"
            )));
        }
        if host.is_empty()
            || host.starts_with('.')
            || host.ends_with('.')
            || host.contains("..")
            || host
                .bytes()
                .any(|byte| !(byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.'))
        {
            return Err(ConfigError::Invalid(format!(
                "the relay domain {value:?} is not a DNS host name"
            )));
        }
        Ok(Self {
            host,
            port: port.filter(|port| *port != 443),
        })
    }

    /// The normalized host without its port.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The explicit non-zero port, when one was configured.
    #[must_use]
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// Returns the `host[:port]` text clients sign and `/v1/auth-info` publishes.
    #[must_use]
    pub fn authority(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    /// Returns the external HTTPS origin for one slug.
    #[must_use]
    pub fn external_origin(&self, slug: &str) -> String {
        format!("https://{slug}.{}", self.authority())
    }

    /// Extracts an online slug from a `Host` header authority.
    ///
    /// Only one lowercase slug label directly under the relay domain matches.
    #[must_use]
    pub fn slug_from_authority(&self, authority: &str) -> Option<String> {
        let (host, port) = split_host_port(authority.trim().trim_end_matches('.'))?;
        if !self.port_acceptable(port) {
            return None;
        }
        let host = host.to_ascii_lowercase();
        self.slug_from_hostname(&host)
    }

    /// Returns whether a `Host` header authority names the apex relay domain.
    #[must_use]
    pub fn is_apex_authority(&self, authority: &str) -> bool {
        let Some((host, port)) = split_host_port(authority.trim().trim_end_matches('.')) else {
            return false;
        };
        self.port_acceptable(port) && host.to_ascii_lowercase() == self.host
    }

    /// Returns whether an authority names the relay itself: the apex domain,
    /// `localhost`, or a loopback IP literal.
    ///
    /// Tunnel hosts (`<slug>.<domain>`) and public IP literals never match, so
    /// they cannot reach `/healthz` or `/v1/*`. Loopback authorities stay
    /// accepted so a test relay and local probes work without DNS.
    #[must_use]
    pub fn is_relay_authority(&self, authority: &str) -> bool {
        if self.is_apex_authority(authority) {
            return true;
        }
        let Some(host) = probe_host(authority) else {
            return false;
        };
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<IpAddr>()
                .is_ok_and(crate::protocol::is_loopback)
    }

    fn port_acceptable(&self, port: Option<u16>) -> bool {
        match self.port {
            Some(expected) => port == Some(expected),
            None => port.is_none() || port == Some(443),
        }
    }

    /// Extracts an online slug from a bare hostname, such as Caddy's TLS ask.
    ///
    /// The TLS ask carries no port, so a configured port is matched against the
    /// hostname alone.
    #[must_use]
    pub fn slug_from_ask_domain(&self, domain: &str) -> Option<String> {
        let (host, _) = split_host_port(domain.trim().trim_end_matches('.'))?;
        self.slug_from_hostname(&host.to_ascii_lowercase())
    }

    fn slug_from_hostname(&self, hostname: &str) -> Option<String> {
        let suffix = format!(".{}", self.host);
        let slug = hostname.strip_suffix(&suffix)?;
        if slug.contains('.') || !crate::protocol::is_slug(slug) {
            return None;
        }
        Some(slug.to_owned())
    }
}

fn parse_port(port: &str) -> Option<u16> {
    if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    port.parse::<u16>().ok().filter(|port| *port != 0)
}

fn split_host_port(value: &str) -> Option<(&str, Option<u16>)> {
    match value.rsplit_once(':') {
        Some((host, port)) => {
            let port = parse_port(port)?;
            (!host.contains(':')).then_some((host, Some(port)))
        }
        None => Some((value, None)),
    }
}

fn probe_host(authority: &str) -> Option<&str> {
    let authority = authority.trim().trim_end_matches('.');
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        let after = &rest[end + 1..];
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            parse_port(port)?;
        }
        let host = &rest[..end];
        return host.parse::<std::net::Ipv6Addr>().ok().map(|_| host);
    }
    let (host, _) = split_host_port(authority)?;
    Some(host)
}

/// The relay's resource caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most simultaneous tunnels the process holds.
    pub max_tunnels: usize,
    /// The most simultaneous streams one tunnel may open.
    pub max_streams_per_tunnel: usize,
    /// The hourly bytes one visitor address may send and receive, in MiB;
    /// zero disables the cap.
    pub max_mb_per_address_per_hour: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_tunnels: DEFAULT_MAX_TUNNELS,
            max_streams_per_tunnel: DEFAULT_MAX_STREAMS_PER_TUNNEL,
            max_mb_per_address_per_hour: DEFAULT_MAX_MB_PER_ADDRESS_PER_HOUR,
        }
    }
}

/// The fully resolved relay configuration.
#[derive(Clone)]
pub struct Config {
    /// The public relay domain.
    pub domain: Domain,
    /// The public listener address.
    pub listen: SocketAddr,
    /// The internal TLS-ask listener address.
    pub internal_listen: SocketAddr,
    /// Whether `X-Forwarded-For` from the listener is trusted.
    pub trust_proxy: bool,
    /// The auth rule.
    pub auth_mode: AuthMode,
    /// The single operator invite token, when configured.
    pub token: Option<String>,
    /// A `tokens.toml` path, when configured.
    pub tokens_file: Option<PathBuf>,
    /// Resource caps.
    pub limits: Limits,
    /// Whether the optional Push Relay routes are enabled (`[push] enabled`).
    pub push_enabled: bool,
    /// Test-only override of the response-header stall timeout.
    #[cfg(feature = "test-support")]
    response_header_timeout: Option<Duration>,
    /// Test-only override of the total request upload/header wait ceiling.
    #[cfg(feature = "test-support")]
    max_request_header_wait: Option<Duration>,
    /// Test-only override of how often the token refresh task checks
    /// `tokens.toml`.
    #[cfg(feature = "test-support")]
    token_refresh_interval: Option<Duration>,
}

impl fmt::Debug for Config {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Config")
            .field("domain", &self.domain)
            .field("listen", &self.listen)
            .field("internal_listen", &self.internal_listen)
            .field("trust_proxy", &self.trust_proxy)
            .field("auth_mode", &self.auth_mode)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("tokens_file", &self.tokens_file)
            .field("limits", &self.limits)
            .field("push_enabled", &self.push_enabled)
            .finish()
    }
}

impl Config {
    /// Builds a minimal token-mode configuration for tests and embedders.
    pub fn new(domain: &str) -> Result<Self, ConfigError> {
        Ok(Self {
            domain: Domain::parse(domain)?,
            listen: DEFAULT_LISTEN
                .parse()
                .expect("the default listen address is valid"),
            internal_listen: DEFAULT_INTERNAL_LISTEN
                .parse()
                .expect("the default internal listen address is valid"),
            trust_proxy: false,
            auth_mode: AuthMode::Token,
            token: None,
            tokens_file: None,
            limits: Limits::default(),
            push_enabled: false,
            #[cfg(feature = "test-support")]
            response_header_timeout: None,
            #[cfg(feature = "test-support")]
            max_request_header_wait: None,
            #[cfg(feature = "test-support")]
            token_refresh_interval: None,
        })
    }

    /// The response-header stall timeout override, when a test set one.
    #[must_use]
    pub fn response_header_timeout(&self) -> Option<Duration> {
        #[cfg(feature = "test-support")]
        {
            self.response_header_timeout
        }
        #[cfg(not(feature = "test-support"))]
        {
            None
        }
    }

    /// The total request header wait ceiling override, when a test set one.
    #[must_use]
    pub fn max_request_header_wait(&self) -> Option<Duration> {
        #[cfg(feature = "test-support")]
        {
            self.max_request_header_wait
        }
        #[cfg(not(feature = "test-support"))]
        {
            None
        }
    }

    /// The token refresh interval override, when a test set one.
    #[must_use]
    pub(crate) fn token_refresh_interval(&self) -> Option<Duration> {
        #[cfg(feature = "test-support")]
        {
            self.token_refresh_interval
        }
        #[cfg(not(feature = "test-support"))]
        {
            None
        }
    }

    /// Enables or disables the optional Push Relay routes for tests.
    #[cfg(feature = "test-support")]
    pub fn set_push_enabled_for_test(&mut self, enabled: bool) {
        self.push_enabled = enabled;
    }

    /// Overrides the response-header stall timeout for integration tests.
    #[cfg(feature = "test-support")]
    pub fn set_response_header_timeout_for_test(&mut self, timeout: Duration) {
        self.response_header_timeout = Some(timeout);
    }

    /// Overrides the total request header wait ceiling for integration tests.
    #[cfg(feature = "test-support")]
    pub fn set_max_request_header_wait_for_test(&mut self, timeout: Duration) {
        self.max_request_header_wait = Some(timeout);
    }

    /// Overrides how often the background task checks `tokens.toml`.
    #[cfg(feature = "test-support")]
    pub fn set_token_refresh_interval_for_test(&mut self, interval: Duration) {
        self.token_refresh_interval = Some(interval);
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    domain: Option<String>,
    listen: Option<String>,
    internal_listen: Option<String>,
    trust_proxy: Option<bool>,
    auth: Option<FileAuth>,
    limits: Option<FileLimits>,
    push: Option<FilePush>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePush {
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileAuth {
    mode: Option<String>,
    token: Option<String>,
    tokens_file: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileLimits {
    max_tunnels: Option<usize>,
    max_streams_per_tunnel: Option<usize>,
    max_mb_per_address_per_hour: Option<u64>,
}

/// Loads `relay.toml` (when present) and applies `NEHA_RELAY_*` overrides.
///
/// `explicit` is the `--config` path or `NEHA_RELAY_CONFIG`. Without either,
/// a `relay.toml` in the current directory is read when it exists and the
/// environment alone is enough when it does not.
pub fn load(explicit: Option<&Path>) -> Result<Config, ConfigError> {
    let env_config = env_string("NEHA_RELAY_CONFIG").map(PathBuf::from);
    let (path, required) = match (explicit, env_config) {
        (Some(path), _) => (Some(path.to_path_buf()), true),
        (None, Some(path)) => (Some(path), true),
        (None, None) => {
            let default = PathBuf::from("relay.toml");
            (default.is_file().then_some(default), false)
        }
    };
    let file = match &path {
        Some(path) => {
            let text = match std::fs::read_to_string(path) {
                Ok(text) => text,
                Err(error) if !required && error.kind() == std::io::ErrorKind::NotFound => {
                    String::new()
                }
                Err(error) => {
                    return Err(ConfigError::Io(format!("{}: {error}", path.display())));
                }
            };
            if text.trim().is_empty() {
                FileConfig {
                    domain: None,
                    listen: None,
                    internal_listen: None,
                    trust_proxy: None,
                    auth: None,
                    limits: None,
                    push: None,
                }
            } else {
                toml::from_str::<FileConfig>(&text)
                    .map_err(|error| ConfigError::Io(format!("{}: {error}", path.display())))?
            }
        }
        None => FileConfig {
            domain: None,
            listen: None,
            internal_listen: None,
            trust_proxy: None,
            auth: None,
            limits: None,
            push: None,
        },
    };
    let base_dir = path
        .as_ref()
        .and_then(|path| path.parent())
        .map(Path::to_path_buf);
    let auth = file.auth.unwrap_or(FileAuth {
        mode: None,
        token: None,
        tokens_file: None,
    });
    let limits = file.limits.unwrap_or(FileLimits {
        max_tunnels: None,
        max_streams_per_tunnel: None,
        max_mb_per_address_per_hour: None,
    });

    let domain = env_string("NEHA_RELAY_DOMAIN")
        .or(file.domain)
        .ok_or_else(|| {
            ConfigError::Invalid(
                "a relay domain is required (domain in relay.toml or NEHA_RELAY_DOMAIN)".to_owned(),
            )
        })?;
    let listen = parse_listen(
        env_string("NEHA_RELAY_LISTEN")
            .or(file.listen)
            .unwrap_or_else(|| DEFAULT_LISTEN.to_owned()),
        "listen",
    )?;
    let internal_listen = parse_listen(
        env_string("NEHA_RELAY_INTERNAL_LISTEN")
            .or(file.internal_listen)
            .unwrap_or_else(|| DEFAULT_INTERNAL_LISTEN.to_owned()),
        "internal_listen",
    )?;
    let trust_proxy = match env_string("NEHA_RELAY_TRUST_PROXY") {
        Some(value) => parse_bool(&value)?,
        None => file.trust_proxy.unwrap_or(false),
    };
    let auth_mode = AuthMode::parse(
        &env_string("NEHA_RELAY_AUTH_MODE")
            .or(auth.mode)
            .unwrap_or_else(|| "token".to_owned()),
    )?;
    let token = env_string("NEHA_RELAY_TOKEN")
        .or(auth.token)
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty());
    let tokens_file = env_string("NEHA_RELAY_TOKENS_FILE")
        .or(auth.tokens_file)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|path| resolve_relative(path, base_dir.as_deref()));
    let limits = Limits {
        max_tunnels: env_usize("NEHA_RELAY_MAX_TUNNELS")?
            .or(limits.max_tunnels)
            .unwrap_or(DEFAULT_MAX_TUNNELS),
        max_streams_per_tunnel: env_usize("NEHA_RELAY_MAX_STREAMS_PER_TUNNEL")?
            .or(limits.max_streams_per_tunnel)
            .unwrap_or(DEFAULT_MAX_STREAMS_PER_TUNNEL),
        max_mb_per_address_per_hour: env_u64("NEHA_RELAY_MAX_MB_PER_ADDRESS_PER_HOUR")?
            .or(limits.max_mb_per_address_per_hour)
            .unwrap_or(DEFAULT_MAX_MB_PER_ADDRESS_PER_HOUR),
    };
    let push_enabled = match env_string("NEHA_RELAY_PUSH_ENABLED") {
        Some(value) => parse_bool_named(&value, "NEHA_RELAY_PUSH_ENABLED")?,
        None => file.push.and_then(|push| push.enabled).unwrap_or(false),
    };
    let config = Config {
        domain: Domain::parse(&domain)?,
        listen,
        internal_listen,
        trust_proxy,
        auth_mode,
        token,
        tokens_file,
        limits,
        push_enabled,
        #[cfg(feature = "test-support")]
        response_header_timeout: None,
        #[cfg(feature = "test-support")]
        max_request_header_wait: None,
        #[cfg(feature = "test-support")]
        token_refresh_interval: None,
    };
    validate(&config)?;
    Ok(config)
}

pub(crate) fn validate_push_mode(config: &Config) -> Result<(), ConfigError> {
    if config.push_enabled && config.auth_mode == AuthMode::Off {
        return Err(ConfigError::Invalid(
            "push.enabled requires auth.mode = \"token\"; invite tokens identify channel owners"
                .to_owned(),
        ));
    }
    Ok(())
}

fn validate(config: &Config) -> Result<(), ConfigError> {
    validate_push_mode(config)?;
    if config.limits.max_tunnels == 0 {
        return Err(ConfigError::Invalid(
            "limits.max_tunnels must be at least 1".to_owned(),
        ));
    }
    if config.limits.max_streams_per_tunnel == 0
        || config.limits.max_streams_per_tunnel > crate::tunnel::MAX_STREAMS_CEILING
    {
        return Err(ConfigError::Invalid(format!(
            "limits.max_streams_per_tunnel must be between 1 and {}",
            crate::tunnel::MAX_STREAMS_CEILING
        )));
    }
    if config.auth_mode == AuthMode::Token && config.token.is_none() && config.tokens_file.is_none()
    {
        return Err(ConfigError::Invalid(
            "auth.mode = \"token\" needs auth.token / NEHA_RELAY_TOKEN or auth.tokens_file / \
             NEHA_RELAY_TOKENS_FILE"
                .to_owned(),
        ));
    }
    Ok(())
}

fn resolve_relative(path: PathBuf, base: Option<&Path>) -> PathBuf {
    if path.is_absolute() {
        return path;
    }
    match base {
        Some(base) if !base.as_os_str().is_empty() => base.join(path),
        _ => path,
    }
}

fn env_string(name: &str) -> Option<String> {
    std::env::var(name).ok().and_then(|value| {
        let value = value.trim().to_owned();
        (!value.is_empty()).then_some(value)
    })
}

fn env_usize(name: &str) -> Result<Option<usize>, ConfigError> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => value
            .trim()
            .parse::<usize>()
            .map(Some)
            .map_err(|_| ConfigError::Invalid(format!("{name} is not a number"))),
        _ => Ok(None),
    }
}

fn env_u64(name: &str) -> Result<Option<u64>, ConfigError> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => value
            .trim()
            .parse::<u64>()
            .map(Some)
            .map_err(|_| ConfigError::Invalid(format!("{name} is not a number"))),
        _ => Ok(None),
    }
}

fn parse_listen(value: String, field: &str) -> Result<SocketAddr, ConfigError> {
    value
        .parse::<SocketAddr>()
        .map_err(|_| ConfigError::Invalid(format!("{field} must be an IP:port address")))
}

fn parse_bool(value: &str) -> Result<bool, ConfigError> {
    parse_bool_named(value, "NEHA_RELAY_TRUST_PROXY")
}

fn parse_bool_named(value: &str, name: &str) -> Result<bool, ConfigError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(ConfigError::Invalid(format!(
            "{name} must be true or false"
        ))),
    }
}

/// One invite token with its fixed hash and tunnel limit.
#[derive(Clone, PartialEq, Eq)]
pub struct TokenEntry {
    /// The operator-facing label.
    pub label: String,
    /// SHA-256 of the plaintext invite token.
    pub hash: [u8; 32],
    /// How many distinct tunnels this token may hold at once.
    pub max_active_tunnels: usize,
}

impl fmt::Debug for TokenEntry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TokenEntry")
            .field("label", &self.label)
            .field("max_active_tunnels", &self.max_active_tunnels)
            .finish_non_exhaustive()
    }
}

/// What an authenticated tunnel carries into the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenIdentity {
    /// The token hash, which keys per-token tunnel accounting.
    pub key: String,
    /// How many distinct tunnels this token may hold at once.
    pub max_active_tunnels: usize,
}

/// Why one tunnel's token was refused.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum TokenAuthError {
    /// No Authorization credential was presented.
    #[error("an invite token is required")]
    Missing,
    /// The presented token is not in the configured set.
    #[error("the invite token is not valid")]
    Invalid,
    /// The token store could not be read.
    #[error("the token store is unavailable: {0}")]
    Unavailable(String),
}

/// Computes the SHA-256 hash stored for an invite token.
#[must_use]
pub fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Lowercase hex of a token hash, as `tokens.toml` stores it.
#[must_use]
pub fn encode_hash(hash: &[u8; 32]) -> String {
    HEXLOWER.encode(hash)
}

fn decode_hash(value: &str) -> Result<[u8; 32], ConfigError> {
    let bytes = HEXLOWER
        .decode(value.trim().to_ascii_lowercase().as_bytes())
        .map_err(|_| ConfigError::Tokens("sha256 must be 64 hexadecimal characters".to_owned()))?;
    bytes
        .try_into()
        .map_err(|_| ConfigError::Tokens("sha256 must be 64 hexadecimal characters".to_owned()))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TokensFile {
    #[serde(default)]
    tokens: Vec<RawToken>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawToken {
    label: String,
    sha256: String,
    #[serde(default = "default_max_active_tunnels")]
    max_active_tunnels: usize,
}

fn default_max_active_tunnels() -> usize {
    DEFAULT_MAX_ACTIVE_TUNNELS
}

fn parse_tokens(text: &str) -> Result<Vec<TokenEntry>, ConfigError> {
    let parsed: TokensFile = toml::from_str(text)
        .map_err(|error| ConfigError::Tokens(format!("not valid TOML: {error}")))?;
    let mut entries = Vec::with_capacity(parsed.tokens.len());
    for raw in parsed.tokens {
        let label = raw.label.trim().to_owned();
        if label.is_empty() {
            return Err(ConfigError::Tokens("a token needs a label".to_owned()));
        }
        if raw.max_active_tunnels == 0 {
            return Err(ConfigError::Tokens(format!(
                "token {label:?} needs max_active_tunnels of at least 1"
            )));
        }
        entries.push(TokenEntry {
            label,
            hash: decode_hash(&raw.sha256)?,
            max_active_tunnels: raw.max_active_tunnels,
        });
    }
    Ok(entries)
}

/// The invite-token snapshot published by the latest refresh.
///
/// A failed refresh publishes an unavailable snapshot until the next good read.
struct ActiveKeys {
    revision: u64,
    modified: Option<SystemTime>,
    entries: Vec<TokenEntry>,
    owner_keys: HashSet<String>,
    unavailable: Option<String>,
}

/// The runtime token set, refreshed in the background when `tokens.toml`
/// changes.
pub struct TokenStore {
    mode: AuthMode,
    single: Option<TokenEntry>,
    tokens_file: Option<PathBuf>,
    snapshot: Mutex<Arc<ActiveKeys>>,
}

impl fmt::Debug for TokenStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TokenStore")
            .field("mode", &self.mode)
            .field("tokens_file", &self.tokens_file)
            .finish_non_exhaustive()
    }
}

impl TokenStore {
    /// Builds the store and validates any configured `tokens.toml` at startup.
    pub fn new(config: &Config) -> Result<Self, ConfigError> {
        let single = config.token.as_deref().map(|token| TokenEntry {
            label: "operator".to_owned(),
            hash: hash_token(token),
            max_active_tunnels: DEFAULT_MAX_ACTIVE_TUNNELS,
        });
        let tokens_file = config.tokens_file.clone();
        let mut active = ActiveKeys {
            revision: 0,
            modified: None,
            entries: Vec::new(),
            owner_keys: active_owner_keys(single.as_ref(), &[]),
            unavailable: None,
        };
        if let Some(path) = &tokens_file {
            let (modified, entries) = read_tokens_file(path)?;
            active.revision = 1;
            active.modified = modified;
            active.owner_keys = active_owner_keys(single.as_ref(), &entries);
            active.entries = entries;
        }
        Ok(Self {
            mode: config.auth_mode,
            single,
            tokens_file,
            snapshot: Mutex::new(Arc::new(active)),
        })
    }

    /// The configured auth rule.
    #[must_use]
    pub fn mode(&self) -> AuthMode {
        self.mode
    }

    /// Verifies one presented bearer token.
    ///
    /// Token mode returns `None` only for `auth.mode = "off"`; a token mode
    /// tunnel always has an identity, so its active-tunnel cap applies.
    pub fn authenticate(
        &self,
        presented: Option<&str>,
    ) -> Result<Option<TokenIdentity>, TokenAuthError> {
        if self.mode == AuthMode::Off {
            return Ok(None);
        }
        let Some(token) = presented else {
            return Err(TokenAuthError::Missing);
        };
        let presented_hash = hash_token(token);
        let snapshot = self.available_keys()?;
        let mut matched: Option<TokenIdentity> = None;
        if let Some(single) = &self.single
            && single.hash.ct_eq(&presented_hash).into()
        {
            matched = Some(TokenIdentity {
                key: encode_hash(&single.hash),
                max_active_tunnels: single.max_active_tunnels,
            });
        }
        for entry in &snapshot.entries {
            if entry.hash.ct_eq(&presented_hash).into() && matched.is_none() {
                matched = Some(TokenIdentity {
                    key: encode_hash(&entry.hash),
                    max_active_tunnels: entry.max_active_tunnels,
                });
            }
        }
        matched.map(Some).ok_or(TokenAuthError::Invalid)
    }

    /// Fails closed when the last refresh could not read `tokens.toml`.
    ///
    /// Request handlers call this against the in-memory snapshot, so they never
    /// perform blocking filesystem I/O.
    pub(crate) fn check_available(&self) -> Result<(), TokenAuthError> {
        self.available_keys().map(|_| ())
    }

    // A caller may have authenticated before a refresh pruned its channels.
    // Serialize the in-memory insert with publication, never with file I/O.
    pub(crate) fn with_active_owner<T>(
        &self,
        owner: &str,
        create: impl FnOnce() -> T,
    ) -> Result<T, TokenAuthError> {
        let keys = self
            .snapshot
            .lock()
            .expect("the token snapshot lock is not poisoned");
        if let Some(message) = &keys.unavailable {
            return Err(TokenAuthError::Unavailable(message.clone()));
        }
        if !keys.owner_keys.contains(owner) {
            return Err(TokenAuthError::Invalid);
        }
        Ok(create())
    }

    /// Returns the current active owner keys whenever the published token
    /// revision advanced past `seen_revision`.
    ///
    /// Reads only the in-memory snapshot; the background refresh publishes new
    /// revisions after `tokens.toml` changes. Returns `Ok(None)` when no
    /// `tokens.toml` is configured or the revision has not changed, so callers
    /// can prune revoked Push Relay channels without extra work on the
    /// steady-state path.
    pub fn reload_active_keys_since(
        &self,
        seen_revision: u64,
    ) -> Result<Option<(u64, HashSet<String>)>, TokenAuthError> {
        if self.tokens_file.is_none() {
            return Ok(None);
        }
        let snapshot = self.available_keys()?;
        if snapshot.revision == seen_revision {
            return Ok(None);
        }
        Ok(Some((snapshot.revision, snapshot.owner_keys.clone())))
    }

    /// Checks `tokens.toml` for changes and publishes a new active-key
    /// snapshot.
    ///
    /// Performs blocking filesystem I/O, so the relay calls it from
    /// `tokio::task::spawn_blocking`, never from a request handler. A failed
    /// read or parse publishes an unavailable snapshot so token mode fails
    /// closed until a later refresh succeeds.
    pub(crate) fn refresh(&self) -> Result<(), TokenAuthError> {
        let Some(path) = &self.tokens_file else {
            return Ok(());
        };
        // The refresh task is the sole writer. It awaits each blocking read
        // before starting the next one.
        let current = self.active_snapshot();
        let observed = match std::fs::metadata(path).and_then(|metadata| metadata.modified()) {
            Ok(modified) => modified,
            Err(error) => {
                let message = format!("{}: {error}", path.display());
                self.publish_unavailable(&current, message.clone());
                return Err(TokenAuthError::Unavailable(message));
            }
        };
        if current.unavailable.is_none() && current.modified == Some(observed) {
            return Ok(());
        }
        match read_tokens_file(path) {
            Ok((modified, entries)) => {
                let owner_keys = active_owner_keys(self.single.as_ref(), &entries);
                self.publish(ActiveKeys {
                    revision: current.revision.saturating_add(1),
                    modified,
                    entries,
                    owner_keys,
                    unavailable: None,
                });
                Ok(())
            }
            Err(error) => {
                let message = error.to_string();
                self.publish_unavailable(&current, message.clone());
                Err(TokenAuthError::Unavailable(message))
            }
        }
    }

    fn available_keys(&self) -> Result<Arc<ActiveKeys>, TokenAuthError> {
        let snapshot = self.active_snapshot();
        if let Some(message) = &snapshot.unavailable {
            return Err(TokenAuthError::Unavailable(message.clone()));
        }
        Ok(snapshot)
    }

    fn active_snapshot(&self) -> Arc<ActiveKeys> {
        Arc::clone(
            &self
                .snapshot
                .lock()
                .expect("the token snapshot lock is not poisoned"),
        )
    }

    fn publish(&self, active: ActiveKeys) {
        *self
            .snapshot
            .lock()
            .expect("the token snapshot lock is not poisoned") = Arc::new(active);
    }

    fn publish_unavailable(&self, current: &ActiveKeys, message: String) {
        self.publish(ActiveKeys {
            revision: current.revision,
            modified: None,
            entries: Vec::new(),
            owner_keys: HashSet::new(),
            unavailable: Some(message),
        });
    }
}

fn active_owner_keys(single: Option<&TokenEntry>, entries: &[TokenEntry]) -> HashSet<String> {
    let mut keys = HashSet::with_capacity(entries.len() + usize::from(single.is_some()));
    if let Some(single) = single {
        keys.insert(encode_hash(&single.hash));
    }
    for entry in entries {
        keys.insert(encode_hash(&entry.hash));
    }
    keys
}

fn read_tokens_file(path: &Path) -> Result<(Option<SystemTime>, Vec<TokenEntry>), ConfigError> {
    let modified = std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .map(Some)
        .map_err(|error| ConfigError::Tokens(format!("{}: {error}", path.display())))?;
    let text = std::fs::read_to_string(path)
        .map_err(|error| ConfigError::Tokens(format!("{}: {error}", path.display())))?;
    Ok((modified, parse_tokens(&text)?))
}

/// A freshly generated invite token and the `tokens.toml` entry for its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedToken {
    /// The plaintext token handed to the operator once.
    pub token: String,
    /// The `[[tokens]]` TOML block that stores only its hash.
    pub entry: String,
}

#[derive(Serialize)]
struct TokensDocument {
    tokens: Vec<TokenDocumentEntry>,
}

#[derive(Serialize)]
struct TokenDocumentEntry {
    label: String,
    sha256: String,
    max_active_tunnels: usize,
}

/// Generates one invite token and the `tokens.toml` entry for it.
pub fn generate_token(
    label: &str,
    max_active_tunnels: usize,
) -> Result<GeneratedToken, ConfigError> {
    let label = label.trim();
    if label.is_empty() {
        return Err(ConfigError::Invalid("a token needs a label".to_owned()));
    }
    if max_active_tunnels == 0 {
        return Err(ConfigError::Invalid(
            "max_active_tunnels must be at least 1".to_owned(),
        ));
    }
    let mut bytes = [0_u8; 32];
    rand::Rng::fill_bytes(&mut rand::rng(), &mut bytes);
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let entry = toml::to_string(&TokensDocument {
        tokens: vec![TokenDocumentEntry {
            label: label.to_owned(),
            sha256: encode_hash(&hash_token(&token)),
            max_active_tunnels,
        }],
    })
    .map_err(|error| ConfigError::Tokens(error.to_string()))?;
    Ok(GeneratedToken { token, entry })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_domains_parse_hosts_ports_and_slugs() {
        let domain = Domain::parse("Relay.Example.COM.").unwrap();
        assert_eq!(domain.authority(), "relay.example.com");
        assert_eq!(
            domain.external_origin("abcdefghijklmnop"),
            "https://abcdefghijklmnop.relay.example.com"
        );
        assert_eq!(
            domain
                .slug_from_authority("abcdefghijklmnop.relay.example.com")
                .as_deref(),
            Some("abcdefghijklmnop")
        );
        assert_eq!(
            domain.slug_from_authority("abcdefghijklmnop.relay.example.com:443"),
            Some("abcdefghijklmnop".to_owned())
        );
        assert_eq!(domain.slug_from_authority("relay.example.com:443"), None);
        assert!(domain.is_apex_authority("relay.example.com"));
        assert!(domain.is_apex_authority("RELAY.example.com:443"));
        assert!(!domain.is_apex_authority("abcdefghijklmnop.relay.example.com"));
        assert!(domain.is_relay_authority("relay.example.com"));
        assert!(domain.is_relay_authority("localhost:8080"));
        assert!(domain.is_relay_authority("127.0.0.1:8080"));
        assert!(domain.is_relay_authority("[::1]:8080"));
        assert!(domain.is_relay_authority("[::ffff:127.0.0.1]:8080"));
        assert!(!domain.is_relay_authority("203.0.113.1"));
        assert!(!domain.is_relay_authority("[2001:db8::1]"));
        assert!(!domain.is_relay_authority("127.0.0.1:notaport"));
        assert!(!domain.is_relay_authority("127.0.0.1:+8080"));
        assert!(!domain.is_relay_authority("127.0.0.1:80@evil.com"));
        assert!(!domain.is_relay_authority("[::1]:junk"));
        assert!(!domain.is_relay_authority("[127.0.0.1]:8080"));
        assert!(!domain.is_relay_authority("[localhost]:8080"));
        assert!(!domain.is_relay_authority("localhost:0"));
        assert!(!domain.is_relay_authority("other.example.com"));
        assert!(!domain.is_relay_authority("abcdefghijklmnop.relay.example.com"));
        assert_eq!(domain.slug_from_authority("a.b.relay.example.com"), None);
        assert_eq!(domain.slug_from_authority("relay.example.com"), None);
        let ported = Domain::parse("relay.localhost:8443").unwrap();
        assert_eq!(
            ported.slug_from_authority("abcdefghijklmnop.relay.localhost:8443"),
            Some("abcdefghijklmnop".to_owned())
        );
        assert_eq!(
            ported.slug_from_authority("abcdefghijklmnop.relay.localhost"),
            None
        );
        assert_eq!(
            ported.slug_from_ask_domain("abcdefghijklmnop.relay.localhost"),
            Some("abcdefghijklmnop".to_owned())
        );
        assert_eq!(
            Domain::parse("relay.example.com:443").unwrap().authority(),
            "relay.example.com"
        );
        assert_eq!(
            Domain::parse("relay.example.com:443")
                .unwrap()
                .external_origin("abcdefghijklmnop"),
            "https://abcdefghijklmnop.relay.example.com"
        );
        for bad in [
            "",
            "https://relay.example.com",
            "relay.example.com/x",
            "bad host",
            "127.0.0.1",
            "127.0.0.1:8443",
            ":443",
            "[::1]",
            "[::1]:8443",
        ] {
            assert!(Domain::parse(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn push_config_defaults_off_and_parses_the_optional_section() {
        assert!(!Config::new("relay.example.com").unwrap().push_enabled);
        let default: FileConfig = toml::from_str("domain = \"relay.example.com\"").unwrap();
        assert!(default.push.is_none());
        let enabled: FileConfig =
            toml::from_str("domain = \"relay.example.com\"\n[push]\nenabled = true").unwrap();
        assert_eq!(enabled.push.unwrap().enabled, Some(true));
        assert!(parse_bool_named("true", "NEHA_RELAY_PUSH_ENABLED").unwrap());
        assert!(parse_bool_named("maybe", "NEHA_RELAY_PUSH_ENABLED").is_err());
        let mut open = Config::new("relay.example.com").unwrap();
        open.auth_mode = AuthMode::Off;
        open.push_enabled = true;
        assert!(validate_push_mode(&open).is_err());
    }

    #[test]
    fn a_token_store_publishes_file_changes_only_on_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.toml");
        let first = generate_token("first", 1).unwrap();
        std::fs::write(&path, &first.entry).unwrap();
        let mut config = Config::new("relay.example.com").unwrap();
        config.token = None;
        config.tokens_file = Some(path.clone());
        let store = TokenStore::new(&config).unwrap();
        assert!(store.authenticate(Some(&first.token)).unwrap().is_some());
        assert!(store.authenticate(Some("wrong")).is_err());

        let second = generate_token("second", 3).unwrap();
        // Bump the mtime explicitly so a coarse filesystem clock cannot hide
        // the rewrite from the background refresh.
        std::fs::write(&path, &second.entry).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() + std::time::Duration::from_secs(1))
            .unwrap();

        // Request-path authentication reads only the published snapshot.
        assert!(store.authenticate(Some(&first.token)).unwrap().is_some());
        assert_eq!(
            store.authenticate(Some(&second.token)),
            Err(TokenAuthError::Invalid)
        );
        assert_eq!(
            store.reload_active_keys_since(1).unwrap(),
            None,
            "the unpublished revision has not advanced yet"
        );

        store.refresh().unwrap();
        assert_eq!(
            store.authenticate(Some(&first.token)),
            Err(TokenAuthError::Invalid)
        );
        let identity = store.authenticate(Some(&second.token)).unwrap().unwrap();
        assert_eq!(identity.max_active_tunnels, 3);
        let (revision, keys) = store.reload_active_keys_since(1).unwrap().unwrap();
        assert_eq!(revision, 2);
        assert!(keys.contains(&identity.key));
    }

    #[test]
    fn a_token_store_fails_closed_while_the_file_is_invalid_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.toml");
        let first = generate_token("first", 1).unwrap();
        std::fs::write(&path, &first.entry).unwrap();
        let mut config = Config::new("relay.example.com").unwrap();
        config.token = None;
        config.tokens_file = Some(path.clone());
        let store = TokenStore::new(&config).unwrap();

        std::fs::write(&path, "not valid toml = [").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() + std::time::Duration::from_secs(1))
            .unwrap();
        // The published snapshot stays in use until the next refresh runs.
        assert!(store.authenticate(Some(&first.token)).unwrap().is_some());
        assert!(matches!(
            store.refresh(),
            Err(TokenAuthError::Unavailable(_))
        ));
        assert!(matches!(
            store.authenticate(Some(&first.token)),
            Err(TokenAuthError::Unavailable(_))
        ));
        assert!(matches!(
            store.check_available(),
            Err(TokenAuthError::Unavailable(_))
        ));
        assert!(matches!(
            store.reload_active_keys_since(1),
            Err(TokenAuthError::Unavailable(_))
        ));

        let second = generate_token("second", 2).unwrap();
        std::fs::write(&path, &second.entry).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() + std::time::Duration::from_secs(2))
            .unwrap();
        store.refresh().unwrap();
        assert!(store.check_available().is_ok());
        assert_eq!(
            store.authenticate(Some(&first.token)),
            Err(TokenAuthError::Invalid)
        );
        assert!(store.authenticate(Some(&second.token)).unwrap().is_some());
    }

    #[test]
    fn generated_tokens_only_persist_their_hash() {
        let generated = generate_token("alice", 2).unwrap();
        assert!(!generated.entry.contains(&generated.token));
        assert!(generated.entry.contains("label = \"alice\""));
        let entries = parse_tokens(&generated.entry).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].hash, hash_token(&generated.token));
        assert_eq!(entries[0].max_active_tunnels, 2);
        assert!(generate_token("", 1).is_err());
        assert!(generate_token("alice", 0).is_err());
    }

    #[test]
    fn the_single_token_and_tokens_file_can_both_authenticate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.toml");
        let multi = generate_token("multi", 2).unwrap();
        std::fs::write(&path, &multi.entry).unwrap();
        let mut config = Config::new("relay.example.com").unwrap();
        config.token = Some("operator-secret".to_owned());
        config.tokens_file = Some(path);
        let store = TokenStore::new(&config).unwrap();
        assert!(
            store
                .authenticate(Some("operator-secret"))
                .unwrap()
                .is_some()
        );
        assert!(store.authenticate(Some(&multi.token)).unwrap().is_some());
        assert!(store.authenticate(None).is_err());
    }
}
