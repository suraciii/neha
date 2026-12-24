//! The self-hosted relay server policy and configuration.
//!
//! `iroh-relay` 1.7 ships an `AccessControl` hook with the authenticated client
//! endpoint id and bearer token, but its stock binary only supports
//! everyone/allowlist/denylist/shared-token/external HTTP auth. Neha embeds
//! `iroh_relay::server::Server` so the relay admits one of three policies:
//!
//! * `off` — open relay (loopback development or an operator-chosen open host);
//! * `token` — one or more static bearer tokens, compared in constant time;
//! * `signed_ticket` — a short-lived [`AdminBootstrapTicket`] from a connect
//!   code or a long-lived [`crate::codec::PeerGrant`] issued by a completed
//!   pair, both signed by a configured Space key. A credential nonce is bound
//!   to the endpoint that first presented it: the same endpoint may reconnect
//!   until expiry, while any other endpoint is rejected. At most
//!   [`MAX_TRACKED_NONCES`] nonces are remembered; a full table refuses
//!   credentials it has not seen until an entry expires.
//!
//! Relay protocol v3 is always required, and the relay advertises its canonical
//! URLs so client handshake signatures are bound to the dialed URL. TLS is
//! configured from manual certificate/key files; QUIC address discovery and
//! the metrics listener are optional and their bind addresses are configurable
//! (443 is the production default but works unprivileged on another port).

use std::{
    collections::HashMap,
    fmt, io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use iroh::EndpointId;
use iroh_relay::{
    http::ProtocolVersion,
    server::{
        Access, AccessControl, CertConfig, ClientRequest, DynAccessControl, QuicConfig,
        RelayConfig, RelayUrls, Server, ServerConfig, TlsConfig,
    },
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _};
use serde::Deserialize;
use subtle::ConstantTimeEq as _;
use thiserror::Error;

use crate::codec::{AdminBootstrapTicket, PEER_GRANT_PREFIX, PeerGrant};

/// The only relay protocol version Neha accepts and advertises.
pub const RELAY_PROTOCOL_VERSION_V3: &str = "iroh-relay-v3";
/// Default plain HTTP listener when TLS is configured (captive portal only).
pub const DEFAULT_HTTP_BIND_ADDR: &str = "0.0.0.0:80";
/// Default HTTPS listener.
pub const DEFAULT_HTTPS_BIND_ADDR: &str = "0.0.0.0:443";
/// Default QUIC address discovery listener.
pub const DEFAULT_QUIC_BIND_ADDR: &str = "0.0.0.0:443";
/// Default metrics listener (loopback only).
pub const DEFAULT_METRICS_BIND_ADDR: &str = "127.0.0.1:9090";
/// Credential nonces the relay remembers at the same time. Once this many
/// unexpired credentials are bound, a credential with an unseen nonce is
/// denied until an entry expires, while bound endpoints keep reconnecting.
pub const MAX_TRACKED_NONCES: usize = 65_536;

const fn http_default() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 80))
}

const fn https_default() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 443))
}

const fn quic_default() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 443))
}

const fn metrics_default() -> SocketAddr {
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9090))
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Relay admission mode.
#[derive(Clone)]
pub enum RelayAuth {
    /// Admit every endpoint (`auth.mode = "off"`).
    Off,
    /// Admit endpoints that present one of these static bearer tokens.
    SharedTokens(Vec<String>),
    /// Admit endpoints that present an [`AdminBootstrapTicket`] signed by one
    /// of the trusted Space keys.
    SignedTicket {
        /// Space public keys whose signatures are trusted.
        trusted_issuers: Vec<EndpointId>,
    },
}

impl fmt::Debug for RelayAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Off => f.write_str("Off"),
            Self::SharedTokens(tokens) => f
                .debug_tuple("SharedTokens")
                .field(&format_args!("{} token(s)", tokens.len()))
                .finish(),
            Self::SignedTicket { trusted_issuers } => f
                .debug_struct("SignedTicket")
                .field(
                    "trusted_issuers",
                    &trusted_issuers
                        .iter()
                        .map(|id| id.fmt_short().to_string())
                        .collect::<Vec<_>>(),
                )
                .finish(),
        }
    }
}

/// Minimum interval between opportunistic full-table sweeps of expired nonces.
/// Capacity exhaustion always prunes immediately regardless of this interval,
/// and expired lookups are evicted in O(1).
const NONCE_PRUNE_INTERVAL_SECS: u64 = 60;

#[derive(Clone, Copy, Debug)]
struct TicketUse {
    endpoint: EndpointId,
    exp: u64,
}

#[derive(Default)]
struct NonceTable {
    entries: HashMap<[u8; 16], TicketUse>,
    last_prune: u64,
}

impl NonceTable {
    fn prune(&mut self, now: u64) {
        self.entries.retain(|_, used| used.exp > now);
        self.last_prune = now;
    }

    fn evict_if_expired(&mut self, nonce: &[u8; 16], now: u64) {
        if self.entries.get(nonce).is_some_and(|used| used.exp <= now) {
            self.entries.remove(nonce);
        }
    }
}

/// `AccessControl` implementation for all three Neha modes.
///
/// Debug output and denial reasons never contain the presented token.
pub struct NehaRelayAccess {
    auth: RelayAuth,
    nonces: Mutex<NonceTable>,
    #[cfg(any(test, feature = "test-support"))]
    denials: tokio::sync::watch::Sender<usize>,
}

impl fmt::Debug for NehaRelayAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NehaRelayAccess")
            .field("auth", &self.auth)
            .field(
                "tracked_nonces",
                &self
                    .nonces
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .entries
                    .len(),
            )
            .finish()
    }
}

impl NehaRelayAccess {
    /// Builds access control from an explicit mode.
    #[must_use]
    pub fn new(auth: RelayAuth) -> Self {
        Self {
            auth,
            nonces: Mutex::new(NonceTable::default()),
            #[cfg(any(test, feature = "test-support"))]
            denials: tokio::sync::watch::channel(0).0,
        }
    }

    /// Admit every endpoint.
    #[must_use]
    pub fn off() -> Self {
        Self::new(RelayAuth::Off)
    }

    /// Admit the listed static tokens.
    pub fn shared_token(tokens: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::new(RelayAuth::SharedTokens(
            tokens.into_iter().map(Into::into).collect(),
        ))
    }

    /// Admit bootstrap tickets signed by the listed Space keys.
    pub fn signed_ticket(issuers: impl IntoIterator<Item = EndpointId>) -> Self {
        Self::new(RelayAuth::SignedTicket {
            trusted_issuers: issuers.into_iter().collect(),
        })
    }

    /// A type-erased handle for [`RelayConfig::access`].
    #[must_use]
    pub fn into_arc(self) -> Arc<dyn DynAccessControl> {
        Arc::new(self)
    }

    /// Number of nonces currently remembered (diagnostics and tests).
    #[must_use]
    pub fn tracked_nonces(&self) -> usize {
        self.nonces
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .len()
    }

    /// Waits until at least `min_count` client connection attempts have been
    /// denied by this access controller.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn wait_for_denial(&self, min_count: usize) {
        let mut rx = self.denials.subscribe();
        let _ = rx.wait_for(|count| *count >= min_count).await;
    }

    fn authorize(&self, token: Option<&str>, endpoint: EndpointId, now: u64) -> Access {
        self.authorize_with_capacity(token, endpoint, now, MAX_TRACKED_NONCES)
    }

    /// `max_tracked_nonces` bounds the nonce table for tests; production
    /// always passes [`MAX_TRACKED_NONCES`].
    fn authorize_with_capacity(
        &self,
        token: Option<&str>,
        endpoint: EndpointId,
        now: u64,
        max_tracked_nonces: usize,
    ) -> Access {
        match &self.auth {
            RelayAuth::Off => Access::Allow,
            RelayAuth::SharedTokens(allowed) => {
                let Some(token) = token else {
                    return deny("missing relay token");
                };
                let mut matched = subtle::Choice::from(0_u8);
                for candidate in allowed {
                    matched |= token.as_bytes().ct_eq(candidate.as_bytes());
                }
                if bool::from(matched) {
                    Access::Allow
                } else {
                    deny("invalid relay token")
                }
            }
            RelayAuth::SignedTicket { trusted_issuers } => {
                let Some(token) = token else {
                    return deny("missing signed relay credential");
                };
                // A connect-code bootstrap ticket is short-lived; a grant from
                // a completed pair is long-lived. Both are signed by a trusted
                // Space key, and their distinct domain/prefix means a bootstrap
                // ticket can never be upgraded into a grant.
                let signed = if token.starts_with(PEER_GRANT_PREFIX) {
                    match PeerGrant::decode_token(token) {
                        Ok(grant) => {
                            if !trusted_issuers.contains(&grant.space_pk) {
                                return deny("untrusted peer grant issuer");
                            }
                            if grant.verify(now, &grant.space_pk).is_err() {
                                if now >= grant.exp {
                                    self.nonces
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                                        .evict_if_expired(&grant.nonce, now);
                                }
                                return deny("peer grant rejected");
                            }
                            (grant.space_pk, grant.nonce, grant.exp)
                        }
                        Err(_) => return deny("invalid peer grant"),
                    }
                } else {
                    match AdminBootstrapTicket::decode_token(token) {
                        Ok(ticket) => {
                            if !trusted_issuers.contains(&ticket.space_pk) {
                                return deny("untrusted bootstrap ticket issuer");
                            }
                            if ticket.verify(now, &ticket.space_pk).is_err() {
                                if now >= ticket.exp {
                                    self.nonces
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                                        .evict_if_expired(&ticket.nonce, now);
                                }
                                return deny("bootstrap ticket rejected");
                            }
                            (ticket.space_pk, ticket.nonce, ticket.exp)
                        }
                        Err(_) => return deny("invalid bootstrap ticket"),
                    }
                };
                let _ = signed.0;
                let mut table = self
                    .nonces
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(used) = table.entries.get(&signed.1).copied() {
                    if used.exp > now {
                        return if used.endpoint == endpoint {
                            Access::Allow
                        } else {
                            deny("signed relay credential was already used by another endpoint")
                        };
                    }
                    table.entries.remove(&signed.1);
                }
                // Sweep expired nonces only when the table is full, the clock
                // stepped backward, or the periodic interval elapsed, instead
                // of O(N) on every auth.
                if table.entries.len() >= max_tracked_nonces
                    || now < table.last_prune
                    || now >= table.last_prune.saturating_add(NONCE_PRUNE_INTERVAL_SECS)
                {
                    table.prune(now);
                }
                // The signature and expiry were verified above, so only a
                // genuine credential can reach the cap; the check and the
                // insert share one lock, so concurrent connects cannot
                // exceed it.
                if table.entries.len() >= max_tracked_nonces {
                    return deny("too many distinct relay credentials are tracked");
                }
                table.entries.insert(
                    signed.1,
                    TicketUse {
                        endpoint,
                        exp: signed.2,
                    },
                );
                Access::Allow
            }
        }
    }
}

fn deny(reason: &'static str) -> Access {
    Access::Deny {
        reason: Some(reason.to_string()),
    }
}

impl AccessControl for NehaRelayAccess {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        let decision = self.authorize(
            request.auth_token().as_deref(),
            request.endpoint_id(),
            unix_now_secs(),
        );
        #[cfg(any(test, feature = "test-support"))]
        if matches!(decision, Access::Deny { .. }) {
            self.denials.send_modify(|count| *count += 1);
        }
        decision
    }
}

/// Relay configuration or startup failed.
#[derive(Debug, Error)]
pub enum RelayError {
    /// The TOML or one of its values is invalid.
    #[error("relay configuration error: {0}")]
    Config(String),
    /// Certificate/key loading or TLS setup failed.
    #[error("relay TLS configuration error: {0}")]
    Tls(String),
    /// A configuration or certificate file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// The file that could not be read.
        path: PathBuf,
        /// The underlying operating-system error.
        #[source]
        source: io::Error,
    },
    /// A listening socket could not be bound before spawning the server.
    #[error("cannot bind relay listener {addr}: {source}")]
    Bind {
        /// The address that failed to bind.
        addr: String,
        /// The underlying operating-system error.
        #[source]
        source: io::Error,
    },
    /// `iroh_relay::server::Server::spawn` failed.
    #[error("relay server failed to start: {0}")]
    Spawn(#[from] iroh_relay::server::SpawnError),
}

/// `access.mode` in the relay TOML file.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelayAccessMode {
    /// Admit every endpoint.
    #[default]
    Off,
    /// Require a static bearer token.
    Token,
    /// Require a Space-signed bootstrap ticket.
    SignedTicket,
}

/// The `[access]` section of the relay TOML file.
#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayAccessConfig {
    /// Admission policy. Defaults to `off`.
    #[serde(default)]
    pub mode: RelayAccessMode,
    /// Inline static bearer tokens for `mode = "token"`.
    #[serde(default)]
    pub tokens: Vec<String>,
    /// A file with one bearer token per line for `mode = "token"`. Blank lines
    /// and lines starting with `#` are ignored.
    #[serde(default)]
    pub token_file: Option<PathBuf>,
    /// Space endpoint ids (base32 or hex) trusted to sign bootstrap tickets
    /// for `mode = "signed_ticket"`.
    #[serde(default)]
    pub trusted_space_keys: Vec<String>,
}

impl RelayAccessConfig {
    fn validate_structure(&self) -> Result<(), RelayError> {
        match self.mode {
            RelayAccessMode::Off => {
                if !self.tokens.is_empty()
                    || self.token_file.is_some()
                    || !self.trusted_space_keys.is_empty()
                {
                    return Err(RelayError::Config(
                        "access.tokens, access.token_file and access.trusted_space_keys require a matching access.mode"
                            .to_string(),
                    ));
                }
            }
            RelayAccessMode::Token => {
                if !self.trusted_space_keys.is_empty() {
                    return Err(RelayError::Config(
                        "access.trusted_space_keys requires access.mode = \"signed_ticket\""
                            .to_string(),
                    ));
                }
                if self.tokens.is_empty() && self.token_file.is_none() {
                    return Err(RelayError::Config(
                        "access.mode = \"token\" requires access.tokens or access.token_file"
                            .to_string(),
                    ));
                }
                if self.tokens.iter().any(|token| token.trim().is_empty()) {
                    return Err(RelayError::Config(
                        "access.tokens must not contain empty tokens".to_string(),
                    ));
                }
            }
            RelayAccessMode::SignedTicket => {
                if !self.tokens.is_empty() || self.token_file.is_some() {
                    return Err(RelayError::Config(
                        "access.tokens and access.token_file require access.mode = \"token\""
                            .to_string(),
                    ));
                }
                if self.trusted_space_keys.is_empty() {
                    return Err(RelayError::Config(
                        "access.mode = \"signed_ticket\" requires access.trusted_space_keys"
                            .to_string(),
                    ));
                }
                for key in &self.trusted_space_keys {
                    key.trim().parse::<EndpointId>().map_err(|_| {
                        RelayError::Config(format!(
                            "access.trusted_space_keys contains an invalid endpoint id: {key}"
                        ))
                    })?;
                }
            }
        }
        Ok(())
    }
}

/// The `[tls]` section of the relay TOML file.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayTlsConfig {
    /// Address of the HTTPS listener.
    #[serde(default = "https_default")]
    pub https_bind_addr: SocketAddr,
    /// PEM certificate chain. The file must include the issuing CA after the
    /// leaf certificate so clients can pin the CA digest.
    #[serde(alias = "manual_cert_path")]
    pub cert_path: PathBuf,
    /// PEM private key (PKCS#8, PKCS#1 or SEC1).
    #[serde(alias = "manual_key_path")]
    pub key_path: PathBuf,
}

/// The relay TOML file.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayFileConfig {
    /// Plain HTTP listener. With TLS configured this only serves the captive
    /// portal probe; without TLS it serves the whole relay.
    #[serde(default = "http_default")]
    pub http_bind_addr: SocketAddr,
    /// Canonical relay URLs advertised to clients. Must be non-empty.
    pub relay_urls: Vec<String>,
    /// Must be `"iroh-relay-v3"`; the relay always enforces v3.
    #[serde(default = "default_min_protocol_version")]
    pub min_protocol_version: String,
    /// Admission policy.
    #[serde(default)]
    pub access: RelayAccessConfig,
    /// Manual TLS certificate/key. Omit for a plaintext development relay.
    #[serde(default)]
    pub tls: Option<RelayTlsConfig>,
    /// Serve QUIC address discovery over UDP (requires `[tls]`).
    #[serde(default)]
    pub enable_quic_addr_discovery: bool,
    /// QUIC address discovery bind address.
    #[serde(default = "quic_default")]
    pub quic_bind_addr: SocketAddr,
    /// Serve the metrics endpoint.
    #[serde(default)]
    pub enable_metrics: bool,
    /// Metrics bind address.
    #[serde(default = "metrics_default")]
    pub metrics_bind_addr: SocketAddr,
}

fn default_min_protocol_version() -> String {
    RELAY_PROTOCOL_VERSION_V3.to_string()
}

impl RelayFileConfig {
    /// Parses and validates a TOML document.
    pub fn parse(text: &str) -> Result<Self, RelayError> {
        Self::parse_with_base(text, None)
    }

    /// Loads and validates a TOML file.
    ///
    /// Relative `tls.cert_path`, `tls.key_path` and `access.token_file` paths
    /// are resolved against the config file's directory.
    pub fn load(path: &Path) -> Result<Self, RelayError> {
        let text = std::fs::read_to_string(path).map_err(|source| RelayError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse_with_base(&text, path.parent())
    }

    fn parse_with_base(text: &str, base: Option<&Path>) -> Result<Self, RelayError> {
        let mut config: Self = toml::from_str(text).map_err(|error| {
            let location = error
                .span()
                .map(|span| format!(" at byte {}", span.start))
                .unwrap_or_default();
            // Report the parser message and offset, not the source line, so a
            // malformed token line is never echoed back into logs.
            RelayError::Config(format!(
                "invalid relay config{location}: {}",
                redact_quoted_strings(error.message())
            ))
        })?;
        if let Some(base) = base {
            config.resolve_relative_paths(base);
        }
        config.validate()?;
        Ok(config)
    }

    fn resolve_relative_paths(&mut self, base: &Path) {
        let resolve = |path: &mut PathBuf| {
            if path.is_relative() {
                *path = base.join(&*path);
            }
        };
        if let Some(tls) = &mut self.tls {
            resolve(&mut tls.cert_path);
            resolve(&mut tls.key_path);
        }
        if let Some(token_file) = &mut self.access.token_file {
            resolve(token_file);
        }
    }

    /// Validates the configuration and returns the parsed relay URLs.
    pub fn validate(&self) -> Result<Vec<iroh::RelayUrl>, RelayError> {
        let version: ProtocolVersion = self.min_protocol_version.parse().map_err(|_| {
            RelayError::Config(format!(
                "unsupported min_protocol_version {:?}; expected {RELAY_PROTOCOL_VERSION_V3:?}",
                self.min_protocol_version
            ))
        })?;
        if version != ProtocolVersion::V3 {
            return Err(RelayError::Config(format!(
                "min_protocol_version must be {RELAY_PROTOCOL_VERSION_V3:?}; this relay requires v3"
            )));
        }
        if self.relay_urls.is_empty() {
            return Err(RelayError::Config(
                "relay_urls must contain at least one URL".to_string(),
            ));
        }
        let mut urls = Vec::with_capacity(self.relay_urls.len());
        for raw in &self.relay_urls {
            let url: iroh::RelayUrl = raw.parse().map_err(|_| {
                RelayError::Config(format!("relay_urls contains an invalid URL: {raw:?}"))
            })?;
            let is_https = raw.starts_with("https://");
            let is_http = raw.starts_with("http://");
            if !is_https && !is_http {
                return Err(RelayError::Config(format!(
                    "relay_urls entries must start with https:// (or http:// for a plaintext relay): {raw:?}"
                )));
            }
            match &self.tls {
                Some(_) if !is_https => {
                    return Err(RelayError::Config(
                        "relay_urls must use https:// when [tls] is configured".to_string(),
                    ));
                }
                None if !is_http => {
                    return Err(RelayError::Config(
                        "relay_urls uses https:// but [tls] is not configured".to_string(),
                    ));
                }
                _ => {}
            }
            urls.push(url);
        }
        if self.enable_quic_addr_discovery && self.tls.is_none() {
            return Err(RelayError::Config(
                "enable_quic_addr_discovery requires [tls]".to_string(),
            ));
        }
        if let Some(tls) = &self.tls
            && (tls.cert_path.as_os_str().is_empty() || tls.key_path.as_os_str().is_empty())
        {
            return Err(RelayError::Config(
                "[tls] requires non-empty cert_path and key_path".to_string(),
            ));
        }
        self.access.validate_structure()?;
        Ok(urls)
    }

    /// Builds the admission policy, reading `access.token_file` when needed.
    pub fn build_access(&self) -> Result<NehaRelayAccess, RelayError> {
        self.access.validate_structure()?;
        match self.access.mode {
            RelayAccessMode::Off => Ok(NehaRelayAccess::off()),
            RelayAccessMode::Token => {
                let mut tokens: Vec<String> = self
                    .access
                    .tokens
                    .iter()
                    .map(|token| token.trim().to_string())
                    .filter(|token| !token.is_empty())
                    .collect();
                if let Some(path) = &self.access.token_file {
                    let text = std::fs::read_to_string(path).map_err(|source| RelayError::Io {
                        path: path.clone(),
                        source,
                    })?;
                    for (index, line) in text.lines().enumerate() {
                        let line = line.trim();
                        if line.is_empty() || line.starts_with('#') {
                            continue;
                        }
                        if line.chars().any(char::is_whitespace) {
                            return Err(RelayError::Config(format!(
                                "access.token_file {} line {} contains whitespace",
                                path.display(),
                                index + 1
                            )));
                        }
                        tokens.push(line.to_string());
                    }
                }
                if tokens.is_empty() {
                    return Err(RelayError::Config(
                        "access.mode = \"token\" resolved no tokens".to_string(),
                    ));
                }
                tokens.sort();
                tokens.dedup();
                Ok(NehaRelayAccess::shared_token(tokens))
            }
            RelayAccessMode::SignedTicket => {
                let mut issuers = Vec::with_capacity(self.access.trusted_space_keys.len());
                for key in &self.access.trusted_space_keys {
                    issuers.push(key.trim().parse::<EndpointId>().map_err(|_| {
                        RelayError::Config(format!(
                            "access.trusted_space_keys contains an invalid endpoint id: {key}"
                        ))
                    })?);
                }
                Ok(NehaRelayAccess::signed_ticket(issuers))
            }
        }
    }
}

/// Redacts quoted literals from a parser message. A malicious or mistaken
/// configuration must never echo a bearer token through an error.
fn redact_quoted_strings(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut chars = message.chars();
    while let Some(ch) = chars.next() {
        if ch == '"' || ch == '\'' {
            out.push(ch);
            out.push_str("<redacted>");
            let mut escaped = false;
            for next in chars.by_ref() {
                if escaped {
                    escaped = false;
                    continue;
                }
                if next == '\\' && ch == '"' {
                    escaped = true;
                    continue;
                }
                if next == ch {
                    break;
                }
            }
            out.push(ch);
        } else {
            out.push(ch);
        }
    }
    out
}

/// Builds a TLS 1.3-only rustls server config for the relay.
///
/// The provider is `iroh_relay::tls::default_provider()`, which offers
/// X25519MLKEM768 first so strict post-quantum clients can connect.
pub fn tls_server_config(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<rustls::ServerConfig, RelayError> {
    let provider = iroh_relay::tls::default_provider();
    rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| RelayError::Tls(format!("TLS 1.3 is unavailable: {error}")))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|error| RelayError::Tls(format!("invalid certificate or private key: {error}")))
}

fn load_tls_server_config(
    cert_path: &Path,
    key_path: &Path,
) -> Result<rustls::ServerConfig, RelayError> {
    let certs = CertificateDer::pem_file_iter(cert_path)
        .map_err(|source| pem_io_error(cert_path, source))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| pem_io_error(cert_path, source))?;
    if certs.is_empty() {
        return Err(RelayError::Tls(format!(
            "certificate file {} contains no certificates",
            cert_path.display()
        )));
    }
    let key =
        PrivateKeyDer::from_pem_file(key_path).map_err(|source| pem_io_error(key_path, source))?;
    tls_server_config(certs, key)
}

fn pem_io_error(path: &Path, source: rustls::pki_types::pem::Error) -> RelayError {
    RelayError::Io {
        path: path.to_path_buf(),
        source: io::Error::other(source),
    }
}

fn bind_loopback_listener() -> Result<(std::net::TcpListener, SocketAddr), RelayError> {
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").map_err(|source| RelayError::Bind {
            addr: "127.0.0.1:0".to_string(),
            source,
        })?;
    let addr = listener.local_addr().map_err(|source| RelayError::Bind {
        addr: "127.0.0.1:0".to_string(),
        source,
    })?;
    Ok((listener, addr))
}

fn relay_urls(urls: &[iroh::RelayUrl]) -> Result<RelayUrls, RelayError> {
    RelayUrls::new(urls.iter().cloned())
        .map_err(|error| RelayError::Config(format!("relay_urls rejected: {error}")))
}

/// Starts a plaintext v3 relay on an ephemeral loopback port.
///
/// Intended for tests and local development: the relay advertises the actual
/// `http://127.0.0.1:<port>` URL it bound.
pub async fn spawn_plain(
    access: Arc<dyn DynAccessControl>,
) -> Result<(Server, iroh::RelayUrl), RelayError> {
    let (listener, addr) = bind_loopback_listener()?;
    let url: iroh::RelayUrl = format!("http://{addr}")
        .parse()
        .map_err(|error| RelayError::Config(format!("invalid loopback relay URL: {error}")))?;
    let mut relay =
        RelayConfig::from_http_listener(listener).map_err(|source| RelayError::Bind {
            addr: addr.to_string(),
            source,
        })?;
    relay.access = access;
    relay.min_protocol_version = ProtocolVersion::V3;
    relay.relay_urls = Some(relay_urls(std::slice::from_ref(&url))?);
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    let server = Server::spawn(config).await?;
    Ok((server, url))
}

/// Starts a TLS v3 relay with QUIC address discovery on ephemeral loopback
/// ports.
///
/// `public_host` is placed in the advertised `https://<host>:<port>` URL and
/// should match a certificate subject name (for example `localhost`).
pub async fn spawn_tls(
    access: Arc<dyn DynAccessControl>,
    server_config: rustls::ServerConfig,
    public_host: &str,
) -> Result<(Server, iroh::RelayUrl), RelayError> {
    let (listener, addr) = bind_loopback_listener()?;
    let url: iroh::RelayUrl = format!("https://{public_host}:{}", addr.port())
        .parse()
        .map_err(|error| RelayError::Config(format!("invalid loopback relay URL: {error}")))?;
    let tls = TlsConfig::from_https_listener(listener, CertConfig::Manual { server_config })
        .map_err(|source| RelayError::Bind {
            addr: addr.to_string(),
            source,
        })?;
    let mut relay = RelayConfig::new((Ipv4Addr::LOCALHOST, 0));
    relay.tls = Some(tls);
    relay.access = access;
    relay.min_protocol_version = ProtocolVersion::V3;
    relay.relay_urls = Some(relay_urls(std::slice::from_ref(&url))?);
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    config.quic = Some(QuicConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await?;
    Ok((server, url))
}

/// Spawns the relay described by a validated [`RelayFileConfig`].
///
/// Returns the running server and its parsed relay URLs. The server always
/// enforces relay protocol v3; its limits, TLS, QUIC address discovery and
/// metrics listener come from the configuration.
pub async fn spawn_relay(
    config: &RelayFileConfig,
) -> Result<(Server, Vec<iroh::RelayUrl>), RelayError> {
    let urls = config.validate()?;
    let access: Arc<dyn DynAccessControl> = Arc::new(config.build_access()?);
    let mut relay = RelayConfig::new(config.http_bind_addr);
    relay.min_protocol_version = ProtocolVersion::V3;
    relay.relay_urls = Some(relay_urls(&urls)?);
    relay.access = access;
    if let Some(tls) = &config.tls {
        let server_tls = load_tls_server_config(&tls.cert_path, &tls.key_path)?;
        relay.tls = Some(TlsConfig::new(
            tls.https_bind_addr,
            CertConfig::Manual {
                server_config: server_tls,
            },
        ));
    }
    let mut server_config = ServerConfig::default();
    if config.enable_quic_addr_discovery {
        if relay.tls.is_none() {
            return Err(RelayError::Config(
                "enable_quic_addr_discovery requires [tls]".to_string(),
            ));
        }
        server_config.quic = Some(QuicConfig::new(config.quic_bind_addr));
    }
    if config.enable_metrics {
        server_config.metrics_addr = Some(config.metrics_bind_addr);
    }
    server_config.relay = Some(relay);
    let server = Server::spawn(server_config).await?;
    Ok((server, urls))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::P2pIdentity;

    fn parse_error(text: &str) -> RelayError {
        match RelayFileConfig::parse(text) {
            Ok(_) => panic!("the relay configuration must be rejected"),
            Err(error) => error,
        }
    }

    fn endpoint(seed: u8) -> EndpointId {
        P2pIdentity::from_bytes([seed; 32]).endpoint_id()
    }

    #[test]
    fn shared_tokens_are_compared_and_missing_tokens_are_denied() {
        let access = NehaRelayAccess::shared_token(["token-one", "token-two"]);
        let peer = endpoint(7);
        assert_eq!(access.authorize(Some("token-two"), peer, 0), Access::Allow);
        assert_eq!(access.authorize(Some("token-one"), peer, 0), Access::Allow);
        assert!(matches!(
            access.authorize(Some("wrong"), peer, 0),
            Access::Deny { .. }
        ));
        assert!(matches!(
            access.authorize(None, peer, 0),
            Access::Deny { .. }
        ));
        // Debug output never contains configured tokens.
        let debug = format!("{access:?}");
        assert!(!debug.contains("token-one"), "{debug}");
        assert!(!debug.contains("token-two"), "{debug}");
    }

    #[test]
    fn signed_ticket_binds_a_nonce_to_the_first_endpoint_until_expiry() {
        let space = P2pIdentity::from_bytes([5_u8; 32]);
        let access = NehaRelayAccess::signed_ticket([space.endpoint_id()]);
        let now = unix_now_secs();
        let ticket = AdminBootstrapTicket::issue(&space.secret_key(), now);
        let token = ticket.encode_token();
        let first = endpoint(7);
        let second = endpoint(8);

        assert_eq!(access.authorize(Some(&token), first, now), Access::Allow);
        assert_eq!(access.tracked_nonces(), 1);
        // Reconnecting with the same ticket from the same endpoint is allowed.
        assert_eq!(
            access.authorize(Some(&token), first, now + 1),
            Access::Allow
        );
        // Another endpoint replaying the ticket is denied until expiry.
        match access.authorize(Some(&token), second, now + 2) {
            Access::Deny { reason } => {
                let reason = reason.unwrap_or_default();
                assert!(reason.contains("already used"), "{reason}");
            }
            Access::Allow => panic!("a second endpoint must not reuse the ticket"),
        }
        assert_eq!(access.tracked_nonces(), 1);

        // A ticket signed by an untrusted Space is denied without tracking.
        let foreign = P2pIdentity::from_bytes([6_u8; 32]);
        let foreign_ticket = AdminBootstrapTicket::issue(&foreign.secret_key(), now);
        assert!(matches!(
            access.authorize(Some(&foreign_ticket.encode_token()), first, now),
            Access::Deny { .. }
        ));
        assert_eq!(access.tracked_nonces(), 1);

        // Over-long lifetimes and malformed tokens are denied.
        let long = AdminBootstrapTicket::issue_until(
            &space.secret_key(),
            now + 3600,
            AdminBootstrapTicket::random_nonce(),
        );
        assert!(matches!(
            access.authorize(Some(&long.encode_token()), first, now),
            Access::Deny { .. }
        ));
        assert!(matches!(
            access.authorize(Some("not-a-ticket"), first, now),
            Access::Deny { .. }
        ));
        assert!(matches!(
            access.authorize(None, first, now),
            Access::Deny { .. }
        ));

        // Expired tickets are denied and their nonces are pruned.
        assert!(matches!(
            access.authorize(Some(&token), first, ticket.exp),
            Access::Deny { .. }
        ));
        assert_eq!(access.tracked_nonces(), 0);
    }

    #[test]
    fn signed_ticket_accepts_a_long_lived_peer_grant_beyond_bootstrap_ttl() {
        let space = P2pIdentity::from_bytes([5_u8; 32]);
        let access = NehaRelayAccess::signed_ticket([space.endpoint_id()]);
        let now = unix_now_secs();
        let grant = PeerGrant::issue(&space.secret_key(), now);
        let token = grant.encode_token();
        let first = endpoint(7);
        let second = endpoint(8);
        assert_eq!(access.authorize(Some(&token), first, now), Access::Allow);
        // Past the ten-minute bootstrap window the same grant still admits
        // the same endpoint; that is what keeps a paired relay client alive.
        assert_eq!(
            access.authorize(Some(&token), first, now + 601),
            Access::Allow
        );
        assert!(matches!(
            access.authorize(Some(&token), second, now + 602),
            Access::Deny { .. }
        ));
        // A grant from an untrusted Space is denied.
        let foreign = P2pIdentity::from_bytes([6_u8; 32]);
        let foreign_grant = PeerGrant::issue(&foreign.secret_key(), now);
        assert!(matches!(
            access.authorize(Some(&foreign_grant.encode_token()), first, now),
            Access::Deny { .. }
        ));
        // After the grant expiry the endpoint is denied and its nonce pruned.
        assert!(matches!(
            access.authorize(Some(&token), first, grant.exp),
            Access::Deny { .. }
        ));
        assert_eq!(access.tracked_nonces(), 0);
    }

    #[test]
    fn access_debug_output_never_contains_tickets_or_tokens() {
        let space = P2pIdentity::from_bytes([5_u8; 32]);
        let ticket = AdminBootstrapTicket::issue(&space.secret_key(), unix_now_secs());
        let token = ticket.encode_token();
        let access = NehaRelayAccess::signed_ticket([space.endpoint_id()]);
        let debug = format!("{access:?}");
        assert!(!debug.contains(&token), "{debug}");
        assert!(!format!("{ticket:?}").contains(&token[..20]));
    }

    #[test]
    fn signed_ticket_nonce_tracking_is_capped_and_only_genuine_credentials_take_capacity() {
        let space = P2pIdentity::from_bytes([5_u8; 32]);
        let access = NehaRelayAccess::signed_ticket([space.endpoint_id()]);
        let now = unix_now_secs();
        let (first, second, third) = (endpoint(7), endpoint(8), endpoint(9));
        let (a, b) = (
            AdminBootstrapTicket::issue(&space.secret_key(), now),
            AdminBootstrapTicket::issue(&space.secret_key(), now),
        );
        let (a, b) = (a.encode_token(), b.encode_token());
        // A grant shares the table and outlives the two tickets.
        let c = PeerGrant::issue(&space.secret_key(), now).encode_token();
        let later = now + crate::codec::TICKET_TTL_SECS;
        assert_eq!(MAX_TRACKED_NONCES, 65_536);

        // Only two distinct credentials fit in a table of that capacity.
        assert_eq!(
            access.authorize_with_capacity(Some(&a), first, now, 2),
            Access::Allow
        );
        assert_eq!(
            access.authorize_with_capacity(Some(&b), second, now, 2),
            Access::Allow
        );
        match access.authorize_with_capacity(Some(&c), third, now, 2) {
            Access::Deny { reason } => {
                let reason = reason.unwrap_or_default();
                assert!(reason.contains("too many"), "{reason}");
            }
            Access::Allow => panic!("a full nonce table must refuse an unseen nonce"),
        }
        assert_eq!(access.tracked_nonces(), 2);

        // A full table changes nothing for the endpoints already bound: they
        // reconnect, and nobody else can take their place.
        assert_eq!(
            access.authorize_with_capacity(Some(&a), first, now + 1, 2),
            Access::Allow
        );
        assert!(matches!(
            access.authorize_with_capacity(Some(&a), second, now + 1, 2),
            Access::Deny { .. }
        ));

        // Untrusted, malformed and missing credentials are denied before they
        // can consume capacity.
        let foreign = P2pIdentity::from_bytes([6_u8; 32]);
        let forged = PeerGrant::issue(&foreign.secret_key(), now).encode_token();
        for token in [Some(forged.as_str()), Some("not-a-ticket"), None] {
            assert!(matches!(
                access.authorize_with_capacity(token, third, now, 2),
                Access::Deny { .. }
            ));
        }
        assert_eq!(access.tracked_nonces(), 2);

        // Expired entries free their slots to the next genuine credential.
        assert_eq!(
            access.authorize_with_capacity(Some(&c), third, later, 2),
            Access::Allow
        );
        // `a` and `b` expired together at `later`; only `c` is left.
        assert_eq!(access.tracked_nonces(), 1);
    }

    const TOKEN_CONFIG: &str = r#"
        relay_urls = ["http://p2p.example.com"]
        http_bind_addr = "127.0.0.1:8080"

        [access]
        mode = "token"
        tokens = ["alpha"]
    "#;

    #[test]
    fn token_config_parses_and_accepts_the_token() {
        let config = RelayFileConfig::parse(TOKEN_CONFIG).unwrap();
        assert_eq!(config.min_protocol_version, RELAY_PROTOCOL_VERSION_V3);
        assert_eq!(config.access.mode, RelayAccessMode::Token);
        assert!(!config.enable_metrics);
        assert!(!config.enable_quic_addr_discovery);
        assert_eq!(
            config.quic_bind_addr,
            DEFAULT_QUIC_BIND_ADDR.parse().unwrap()
        );
        let access = config.build_access().unwrap();
        assert_eq!(
            access.authorize(Some("alpha"), endpoint(1), 0),
            Access::Allow
        );
        assert!(matches!(
            access.authorize(Some("beta"), endpoint(1), 0),
            Access::Deny { .. }
        ));
    }

    #[test]
    fn signed_ticket_config_builds_trusted_issuers() {
        let space = P2pIdentity::from_bytes([5_u8; 32]);
        let key = space.endpoint_id().to_string();
        let text = format!(
            r#"
                relay_urls = ["http://p2p.example.com"]
                [access]
                mode = "signed_ticket"
                trusted_space_keys = ["{key}"]
            "#
        );
        let config = RelayFileConfig::parse(&text).unwrap();
        let access = config.build_access().unwrap();
        let ticket = AdminBootstrapTicket::issue(&space.secret_key(), unix_now_secs());
        assert_eq!(
            access.authorize(Some(&ticket.encode_token()), endpoint(1), unix_now_secs()),
            Access::Allow
        );
    }

    #[test]
    fn invalid_configurations_are_rejected_without_echoing_tokens() {
        // Wrong protocol version (v2 and unknown strings).
        for version in ["iroh-relay-v2", "iroh-relay-v4", "v3"] {
            let text = format!(
                "relay_urls = [\"http://p2p.example.com\"]\nmin_protocol_version = {version:?}\n"
            );
            assert!(matches!(
                RelayFileConfig::parse(&text),
                Err(RelayError::Config(_))
            ));
        }
        // Missing access configuration for the requested mode.
        let no_token = r#"
            relay_urls = ["http://p2p.example.com"]
            [access]
            mode = "token"
        "#;
        assert!(RelayFileConfig::parse(no_token).is_err());
        // Empty token values.
        let empty_token = r#"
            relay_urls = ["http://p2p.example.com"]
            [access]
            mode = "token"
            tokens = ["secret-value", "  "]
        "#;
        let error = parse_error(empty_token);
        assert!(!error.to_string().contains("secret-value"), "{error}");
        // Off mode with configured secrets is a configuration mistake.
        let off_with_tokens = r#"
            relay_urls = ["http://p2p.example.com"]
            [access]
            mode = "off"
            tokens = ["secret-value"]
        "#;
        let error = parse_error(off_with_tokens);
        assert!(!error.to_string().contains("secret-value"), "{error}");
        // A TOML type error on a token field must not echo the token either.
        let mistyped_token = r#"
            relay_urls = ["http://p2p.example.com"]
            [access]
            mode = "token"
            tokens = "super-secret-token"
        "#;
        let error = parse_error(mistyped_token);
        assert!(!error.to_string().contains("super-secret-token"), "{error}");
        // Unknown fields are rejected.
        let unknown = r#"
            relay_urls = ["https://p2p.example.com"]
            surprise = true
        "#;
        assert!(RelayFileConfig::parse(unknown).is_err());
        // TLS mode requires https relay URLs; plaintext requires http.
        let tls_http = r#"
            relay_urls = ["http://p2p.example.com"]
            [tls]
            cert_path = "/etc/neha-relay/fullchain.pem"
            key_path = "/etc/neha-relay/privkey.pem"
        "#;
        assert!(RelayFileConfig::parse(tls_http).is_err());
        let plain_https = r#"
            relay_urls = ["https://p2p.example.com"]
        "#;
        assert!(RelayFileConfig::parse(plain_https).is_err());
        // QUIC address discovery needs TLS.
        let qad_without_tls = r#"
            relay_urls = ["http://p2p.example.com"]
            enable_quic_addr_discovery = true
        "#;
        assert!(RelayFileConfig::parse(qad_without_tls).is_err());
    }

    #[test]
    fn token_file_lines_and_relative_paths_are_resolved_from_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = dir.path().join("tokens.txt");
        std::fs::write(
            &tokens,
            "# operator tokens\n\n file-token \n# trailing comment\n",
        )
        .unwrap();
        let config_path = dir.path().join("relay.toml");
        std::fs::write(
            &config_path,
            r#"
relay_urls = ["http://p2p.example.com"]
[access]
mode = "token"
token_file = "tokens.txt"
"#,
        )
        .unwrap();
        let config = RelayFileConfig::load(&config_path).unwrap();
        assert_eq!(config.access.token_file.as_deref(), Some(tokens.as_path()));
        let access = config.build_access().unwrap();
        assert_eq!(
            access.authorize(Some("file-token"), endpoint(1), 0),
            Access::Allow
        );

        // A line with internal whitespace is rejected without echoing it.
        std::fs::write(&tokens, "two words secret\n").unwrap();
        let error = config.build_access().unwrap_err();
        assert!(!error.to_string().contains("two words secret"), "{error}");

        // Missing token files surface as I/O errors naming the path.
        std::fs::remove_file(&tokens).unwrap();
        let error = config.build_access().unwrap_err();
        assert!(matches!(error, RelayError::Io { .. }));
        assert!(error.to_string().contains("tokens.txt"), "{error}");
    }

    #[test]
    fn relative_tls_paths_are_resolved_against_the_config_directory() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("relay.toml");
        std::fs::write(
            &config_path,
            r#"
relay_urls = ["https://p2p.example.com"]
enable_quic_addr_discovery = true
quic_bind_addr = "127.0.0.1:7842"
enable_metrics = true
metrics_bind_addr = "127.0.0.1:9091"
[tls]
https_bind_addr = "127.0.0.1:8443"
cert_path = "certs/fullchain.pem"
key_path = "certs/privkey.pem"
"#,
        )
        .unwrap();
        let config = RelayFileConfig::load(&config_path).unwrap();
        let tls = config.tls.as_ref().unwrap();
        assert_eq!(tls.cert_path, dir.path().join("certs/fullchain.pem"));
        assert_eq!(tls.key_path, dir.path().join("certs/privkey.pem"));
        assert_eq!(tls.https_bind_addr, "127.0.0.1:8443".parse().unwrap());
        assert!(config.enable_quic_addr_discovery);
        assert_eq!(config.quic_bind_addr, "127.0.0.1:7842".parse().unwrap());
        assert!(config.enable_metrics);
        assert_eq!(config.metrics_bind_addr, "127.0.0.1:9091".parse().unwrap());
    }

    #[tokio::test]
    async fn spawn_relay_reports_missing_certificate_files() {
        let dir = tempfile::tempdir().unwrap();
        let config = RelayFileConfig::parse(&format!(
            r#"
relay_urls = ["https://p2p.example.com"]
tls = {{ https_bind_addr = "127.0.0.1:0", cert_path = "{cert}", key_path = "{key}" }}
"#,
            cert = dir.path().join("missing.crt").display(),
            key = dir.path().join("missing.key").display()
        ))
        .unwrap();
        let error = spawn_relay(&config).await.unwrap_err();
        assert!(matches!(error, RelayError::Io { .. }), "{error}");
        assert!(error.to_string().contains("missing.crt"), "{error}");
    }
}
