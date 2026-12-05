//! Which peers may name a client in `X-Forwarded-For`.
//!
//! A Space behind a TLS proxy receives every request from the proxy, so the
//! TCP peer is not the client. The operator names the proxies the Space
//! believes; a request from a named proxy carries the client address in the
//! last forwarded value, and a request from any other peer is counted by its
//! own address. Reading only named proxies keeps a caller from choosing its
//! own address for a rate limit.
//!
//! The chain is single-hop by requirement: the public proxy overwrites
//! `X-Forwarded-For`, or writes its final value from the request's TCP peer.
//! The Space cannot tell who wrote a well-formed value, so a proxy that
//! forwards a client-supplied header unchanged defeats this boundary.

use std::io;
use std::net::{IpAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, Method, Uri};
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::config::DeploymentMode;

/// The most proxies one Space may name.
const MAX_PROXIES: usize = 64;

/// The internal Gateway signature header.
const GATEWAY_SIGNATURE_HEADER: &str = "x-neha-gateway-signature";

/// The accepted Gateway clock window in seconds.
const GATEWAY_WINDOW_SECONDS: i64 = 30;

/// One address range a Space believes as a proxy.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Trusted {
    /// The first address of the range.
    network: IpAddr,
    /// The prefix length of the range.
    prefix: u8,
}

/// The peers whose forwarded client address a Space reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TrustedProxies {
    entries: Vec<Trusted>,
}

/// The optional HMAC credential that authenticates Gateway traffic.
#[derive(Clone)]
pub(crate) struct GatewayAuth {
    secret: Vec<u8>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl std::fmt::Debug for GatewayAuth {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GatewayAuth")
            .field("configured", &true)
            .finish_non_exhaustive()
    }
}

impl GatewayAuth {
    /// Produces the internal request signature used by the Host wake scanner.
    pub(crate) fn sign(&self, method: &Method, uri: &Uri, host: &str) -> Option<String> {
        let timestamp = (self.now)();
        let target = uri
            .path_and_query()
            .map_or_else(|| uri.path().to_owned(), |value| value.as_str().to_owned());
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.secret).expect("HMAC accepts any key size");
        mac.update(format!("{} {}\n{}\n{}", method.as_str(), target, timestamp, host).as_bytes());
        Some(format!(
            "t={timestamp},v={}",
            hex(&mac.finalize().into_bytes())
        ))
    }

    /// Reads `NEHA_GATEWAY_SECRET`; absent keeps the existing proxy behavior.
    pub(crate) fn from_env() -> Result<Option<Self>, String> {
        let Some(value) = std::env::var_os("NEHA_GATEWAY_SECRET") else {
            return Ok(None);
        };
        let value = value
            .to_str()
            .ok_or_else(|| "NEHA_GATEWAY_SECRET is not UTF-8".to_owned())?;
        if value.is_empty() {
            return Err("NEHA_GATEWAY_SECRET must not be empty".to_owned());
        }
        Ok(Some(Self {
            secret: value.as_bytes().to_vec(),
            now: Arc::new(unix_now),
        }))
    }

    /// Builds a verifier with a controllable clock for deterministic tests.
    #[cfg(test)]
    fn with_clock(secret: &[u8], now: i64) -> Self {
        Self {
            secret: secret.to_vec(),
            now: Arc::new(move || now),
        }
    }

    /// Returns whether one request carries a valid, timely Gateway signature.
    fn verifies(&self, method: &Method, uri: &Uri, headers: &HeaderMap) -> bool {
        let Some(host) = headers
            .get(axum::http::header::HOST)
            .and_then(|value| value.to_str().ok())
        else {
            return false;
        };
        let Some(value) = headers
            .get(GATEWAY_SIGNATURE_HEADER)
            .and_then(|value| value.to_str().ok())
        else {
            return false;
        };
        let Some((timestamp, signature)) = value.split_once(',') else {
            return false;
        };
        let Some(timestamp) = timestamp.strip_prefix("t=") else {
            return false;
        };
        let Some(signature) = signature.strip_prefix("v=") else {
            return false;
        };
        if signature.len() != 64 || !signature.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return false;
        }
        let Ok(timestamp) = timestamp.parse::<i64>() else {
            return false;
        };
        let now = (self.now)();
        if timestamp < now.saturating_sub(GATEWAY_WINDOW_SECONDS)
            || timestamp > now.saturating_add(GATEWAY_WINDOW_SECONDS)
        {
            return false;
        }
        let mut supplied = [0_u8; 32];
        let (pairs, remainder) = signature.as_bytes().as_chunks::<2>();
        debug_assert!(remainder.is_empty());
        for (byte, pair) in supplied.iter_mut().zip(pairs) {
            let Ok(high) = u8::from_str_radix(std::str::from_utf8(&pair[..1]).unwrap(), 16) else {
                return false;
            };
            let Ok(low) = u8::from_str_radix(std::str::from_utf8(&pair[1..]).unwrap(), 16) else {
                return false;
            };
            *byte = (high << 4) | low;
        }
        let target = uri
            .path_and_query()
            .map_or_else(|| uri.path().to_owned(), |value| value.as_str().to_owned());
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.secret).expect("HMAC accepts any key size");
        mac.update(format!("{} {}\n{}\n{}", method.as_str(), target, timestamp, host).as_bytes());
        let expected = mac.finalize().into_bytes();
        bool::from(expected.as_slice().ct_eq(&supplied))
    }
}

/// Lowercase hexadecimal without another encoding dependency.
fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

/// The proxy trust configuration of one listener.
#[derive(Clone, Debug)]
pub(crate) struct ProxyConfig {
    deployment: DeploymentMode,
    trusted: Option<TrustedProxies>,
    gateway: Option<GatewayAuth>,
}

impl ProxyConfig {
    /// Builds the loopback-only policy used by independently opened test runtimes.
    #[cfg(feature = "test-support")]
    pub(crate) fn local_for_test() -> Self {
        Self {
            deployment: DeploymentMode::Local,
            trusted: None,
            gateway: None,
        }
    }

    /// Builds a signed Cluster policy without process-wide environment state.
    #[cfg(feature = "test-support")]
    pub(crate) fn cluster_for_test(secret: &str, trusted: &str) -> Result<Self, String> {
        if secret.is_empty() {
            return Err("the test Gateway secret must not be empty".to_owned());
        }
        let trusted = TrustedProxies::parse_with_mode(trusted, DeploymentMode::Cluster, |host| {
            (host, 0).to_socket_addrs().map(|addresses| {
                addresses
                    .map(|address| address.ip())
                    .collect::<Vec<IpAddr>>()
            })
        })?;
        Ok(Self {
            deployment: DeploymentMode::Cluster,
            trusted: Some(trusted),
            gateway: Some(GatewayAuth {
                secret: secret.as_bytes().to_vec(),
                now: Arc::new(unix_now),
            }),
        })
    }

    /// Signs one internal Gateway request when Gateway authentication is configured.
    pub(crate) fn sign_internal(&self, method: &Method, uri: &Uri, host: &str) -> Option<String> {
        self.gateway
            .as_ref()
            .and_then(|gateway| gateway.sign(method, uri, host))
    }

    /// Reads the proxy and Gateway settings for one deployment mode.
    pub(crate) fn from_env(deployment: DeploymentMode) -> Result<Self, String> {
        let trusted = TrustedProxies::from_env_for(deployment)?;
        let gateway = GatewayAuth::from_env()?;
        if deployment.is_cluster() && gateway.is_none() {
            return Err("Cluster deployments require NEHA_GATEWAY_SECRET".to_owned());
        }
        Ok(Self {
            deployment,
            trusted,
            gateway,
        })
    }

    /// Returns the deployment this policy was validated for.
    #[must_use]
    pub(crate) fn deployment(&self) -> DeploymentMode {
        self.deployment
    }

    /// Returns whether internal routes must pass Gateway authentication.
    #[must_use]
    pub(crate) fn internal_auth_required(&self) -> bool {
        self.deployment.is_cluster() || self.gateway.is_some()
    }

    /// Returns the policy for a delegated Space listener.
    ///
    /// Without Gateway authentication, delegated Spaces keep their historical
    /// empty proxy list. A signed deployment shares the root listener's ranges.
    pub(crate) fn for_delegated_space(&self) -> Self {
        if self.gateway.is_some() {
            self.clone()
        } else {
            Self {
                deployment: self.deployment,
                trusted: None,
                gateway: None,
            }
        }
    }

    /// Returns the client address, trusting forwarded values only from an
    /// authenticated Gateway in the configured ranges.
    pub(crate) fn client_ip(
        &self,
        peer: IpAddr,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> IpAddr {
        let peer = canonical(peer);
        if is_worker_path(uri.path()) {
            return peer;
        }
        if self
            .gateway
            .as_ref()
            .is_some_and(|gateway| !gateway.verifies(method, uri, headers))
        {
            return peer;
        }
        let trusted_peer = match self.deployment {
            DeploymentMode::Cluster => {
                self.gateway.is_some()
                    && self
                        .trusted
                        .as_ref()
                        .is_some_and(|trusted| trusted.allows(peer))
            }
            DeploymentMode::Local | DeploymentMode::Standalone if self.gateway.is_some() => self
                .trusted
                .as_ref()
                .is_some_and(|trusted| trusted.allows(peer)),
            DeploymentMode::Local | DeploymentMode::Standalone => {
                peer.is_loopback()
                    || self
                        .trusted
                        .as_ref()
                        .is_some_and(|trusted| trusted.allows(peer))
            }
        };
        if !trusted_peer {
            return peer;
        }
        forwarded_address_from(headers, self.trusted.as_ref()).unwrap_or(peer)
    }

    /// Returns whether an internal control request may pass the proxy gate.
    #[must_use]
    pub(crate) fn internal_allowed(
        &self,
        peer: IpAddr,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> bool {
        if is_worker_path(uri.path()) {
            return false;
        }
        let Some(gateway) = &self.gateway else {
            return false;
        };
        self.trusted
            .as_ref()
            .is_some_and(|trusted| trusted.allows(canonical(peer)))
            && gateway.verifies(method, uri, headers)
    }
}

/// Returns whether a path is a Worker's outbound Computer channel.
fn is_worker_path(path: &str) -> bool {
    matches!(path, "/api/computer/socket" | "/api/computer/screen")
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

impl TrustedProxies {
    /// Reads the proxies from `NEHA_TRUSTED_PROXIES`.
    ///
    /// The value is a comma-separated list of addresses, CIDR ranges, or
    /// hostnames. A hostname is resolved once, at start. An unset or empty
    /// value trusts no proxy; anything else refuses the start when it cannot
    /// be used.
    pub(crate) fn from_env_for(deployment: DeploymentMode) -> Result<Option<Self>, String> {
        let Some(value) = std::env::var_os("NEHA_TRUSTED_PROXIES") else {
            return Ok(None);
        };
        let value = value
            .to_str()
            .ok_or_else(|| "NEHA_TRUSTED_PROXIES is not UTF-8".to_owned())?;

        Self::parse_with_mode(value, deployment, |host| {
            (host, 0).to_socket_addrs().map(|addresses| {
                addresses
                    .map(|address| address.ip())
                    .collect::<Vec<IpAddr>>()
            })
        })
        .map(|proxies| (!proxies.entries.is_empty()).then_some(proxies))
    }

    /// Reads a list of proxies, resolving hostnames through `resolve`.
    #[cfg(test)]
    fn parse_with(
        value: &str,
        resolve: impl FnMut(&str) -> io::Result<Vec<IpAddr>>,
    ) -> Result<Self, String> {
        Self::parse_with_mode(value, DeploymentMode::Standalone, resolve)
    }

    /// Reads a list of proxies under one deployment's hostname policy.
    fn parse_with_mode(
        value: &str,
        deployment: DeploymentMode,
        mut resolve: impl FnMut(&str) -> io::Result<Vec<IpAddr>>,
    ) -> Result<Self, String> {
        let mut entries = Vec::new();
        for entry in value.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            if entries.len() >= MAX_PROXIES {
                return Err(format!(
                    "NEHA_TRUSTED_PROXIES names more than {MAX_PROXIES} proxies"
                ));
            }
            match parse_entry(entry, deployment, &mut resolve) {
                Ok(parsed) => entries.extend(parsed),
                Err(reason) => {
                    return Err(format!(
                        "NEHA_TRUSTED_PROXIES has an entry that cannot be used: {reason}"
                    ));
                }
            }
            if entries.len() > MAX_PROXIES {
                return Err(format!(
                    "NEHA_TRUSTED_PROXIES names more than {MAX_PROXIES} addresses"
                ));
            }
        }

        Ok(Self { entries })
    }

    /// Returns whether `address` is one of the named proxies, counting an
    /// IPv4-mapped IPv6 address as the IPv4 address it names.
    fn allows(&self, address: IpAddr) -> bool {
        self.entries.iter().any(|entry| entry.contains(address))
    }
}

impl Trusted {
    /// Returns whether `address` is inside this range.
    fn contains(&self, address: IpAddr) -> bool {
        match (self.network, address) {
            (IpAddr::V4(network), address) => {
                let IpAddr::V4(address) = canonical(address) else {
                    return false;
                };
                matches_prefix(&network.octets(), &address.octets(), self.prefix)
            }
            (IpAddr::V6(network), address) => {
                // A mapped range names IPv4 addresses, and its prefix counts
                // the 96 mapping bits. Compare in the four-byte family so the
                // prefix and the address always have the same width.
                if let Some(network) = network.to_ipv4_mapped() {
                    if self.prefix >= 96 {
                        let IpAddr::V4(address) = canonical(address) else {
                            return false;
                        };
                        return matches_prefix(
                            &network.octets(),
                            &address.octets(),
                            self.prefix - 96,
                        );
                    }
                    let address = match address {
                        IpAddr::V4(address) => address.to_ipv6_mapped(),
                        IpAddr::V6(address) => address,
                    };
                    return matches_prefix(&network.octets(), &address.octets(), self.prefix);
                }
                let IpAddr::V6(address) = address else {
                    return false;
                };
                matches_prefix(&network.octets(), &address.octets(), self.prefix)
            }
        }
    }
}

/// Parses one entry: an address, a CIDR range, or a hostname.
fn parse_entry(
    entry: &str,
    deployment: DeploymentMode,
    resolve: &mut impl FnMut(&str) -> io::Result<Vec<IpAddr>>,
) -> Result<Vec<Trusted>, String> {
    if let Some((address, prefix)) = entry.split_once('/') {
        let address: IpAddr = address
            .trim()
            .parse()
            .map_err(|_| format!("{entry} is not an address with a prefix"))?;
        let prefix: u8 = prefix
            .trim()
            .parse()
            .map_err(|_| format!("{entry} has no prefix length"))?;
        let maximum = match address {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        if prefix > maximum {
            return Err(format!("{entry} has a prefix longer than {maximum}"));
        }
        return Ok(vec![Trusted {
            network: masked(address, prefix),
            prefix,
        }]);
    }

    if let Ok(address) = entry.parse::<IpAddr>() {
        let prefix = match address {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        return Ok(vec![Trusted {
            network: address,
            prefix,
        }]);
    }

    if entry.contains(char::is_whitespace) || entry.contains('[') || entry.contains(']') {
        return Err(format!("{entry} is not an address, range, or hostname"));
    }
    if deployment.is_cluster() {
        return Err(format!(
            "Cluster NEHA_TRUSTED_PROXIES entries must be IP addresses or CIDR ranges, not {entry}"
        ));
    }
    let addresses =
        resolve(entry).map_err(|error| format!("cannot resolve proxy {entry}: {error}"))?;
    if addresses.is_empty() {
        return Err(format!("proxy {entry} resolves to no address"));
    }

    Ok(addresses
        .into_iter()
        .map(|address| {
            let prefix = match address {
                IpAddr::V4(_) => 32,
                IpAddr::V6(_) => 128,
            };
            Trusted {
                network: address,
                prefix,
            }
        })
        .collect())
}

/// Maps an IPv4-mapped IPv6 address to the IPv4 address it names.
///
/// A dual-stack listener reports a proxy's IPv4 address in the mapped form,
/// and an X-Forwarded-For value can spell either form. One peer must land in
/// one bucket, or the same client would count twice.
fn canonical(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map_or(IpAddr::V6(address), IpAddr::V4),
        IpAddr::V4(address) => IpAddr::V4(address),
    }
}

/// Zeroes the host bits of an address, so a range names one network.
fn masked(address: IpAddr, prefix: u8) -> IpAddr {
    match address {
        IpAddr::V4(address) => {
            let bits = if prefix == 0 {
                0
            } else {
                u32::from(address) & (u32::MAX << (32 - prefix))
            };
            IpAddr::V4(bits.into())
        }
        IpAddr::V6(address) => {
            let bits = if prefix == 0 {
                0
            } else {
                u128::from(address) & (u128::MAX << (128 - prefix))
            };
            IpAddr::V6(bits.into())
        }
    }
}

/// Returns whether the first `prefix` bits of two addresses are equal.
fn matches_prefix(network: &[u8], address: &[u8], prefix: u8) -> bool {
    let whole = usize::from(prefix / 8);
    if network[..whole] != address[..whole] {
        return false;
    }
    let rest = prefix % 8;
    rest == 0 || (network[whole] ^ address[whole]) & (0xFF << (8 - rest)) == 0
}

/// Reads the final forwarded value after the caller has trusted the peer.
///
/// A malformed final field falls back to the peer rather than exposing an
/// earlier client-supplied value. A loopback value or another configured proxy
/// is not a client address.
fn forwarded_address_from(headers: &HeaderMap, trusted: Option<&TrustedProxies>) -> Option<IpAddr> {
    // Select the final raw field first. A malformed field must fall back to the
    // peer, not expose an earlier client-supplied field.
    let value = headers.get_all("x-forwarded-for").iter().next_back()?;
    let value = value.to_str().ok()?;

    forwarded_address(value)
        .filter(|address| !address.is_loopback())
        .filter(|address| !trusted.is_some_and(|trusted| trusted.allows(*address)))
}

/// Returns the last address in one forwarded field, or `None` when it is not
/// an address. Earlier values are the client's claim, not the proxy's.
fn forwarded_address(value: &str) -> Option<IpAddr> {
    let last = value.split(',').next_back()?.trim();
    // Only a matched pair is a wrapper; one side alone is not an address.
    let last = if let Some(inner) = last
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
    {
        inner
    } else {
        last
    };
    let last = if let Some(inner) = last
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
    {
        inner
    } else {
        last
    };
    last.parse().ok().map(canonical)
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use axum::http::{HeaderMap, HeaderValue, Method, Uri};

    use crate::config::DeploymentMode;

    use super::{GatewayAuth, ProxyConfig, TrustedProxies, forwarded_address};

    fn ip(value: [u8; 4]) -> IpAddr {
        IpAddr::from(Ipv4Addr::from(value))
    }

    fn headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_str(value).unwrap());
        headers
    }

    fn trusted(value: &str) -> TrustedProxies {
        TrustedProxies::parse_with(value, |_| Ok(vec![ip([192, 0, 2, 9])])).unwrap()
    }

    fn client_ip(peer: IpAddr, headers: &HeaderMap, trusted: Option<&TrustedProxies>) -> IpAddr {
        ProxyConfig {
            deployment: DeploymentMode::Standalone,
            trusted: trusted.cloned(),
            gateway: None,
        }
        .client_ip(peer, &Method::GET, &Uri::from_static("/"), headers)
    }

    fn signed_headers(
        secret: &[u8],
        timestamp: i64,
        method: &str,
        target: &str,
        host: &str,
    ) -> HeaderMap {
        use data_encoding::HEXLOWER_PERMISSIVE;
        use hmac::{Hmac, KeyInit as _, Mac as _};
        use sha2::Sha256;

        let mut mac = Hmac::<Sha256>::new_from_slice(secret).unwrap();
        mac.update(format!("{method} {target}\n{timestamp}\n{host}").as_bytes());
        let signature = HEXLOWER_PERMISSIVE.encode(&mac.finalize().into_bytes());
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_str(host).unwrap(),
        );
        headers.insert(
            super::GATEWAY_SIGNATURE_HEADER,
            HeaderValue::from_str(&format!("t={timestamp},v={signature}")).unwrap(),
        );
        headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        headers
    }

    fn gateway_config(secret: &[u8], now: i64, trusted_value: &str) -> ProxyConfig {
        ProxyConfig {
            deployment: DeploymentMode::Standalone,
            trusted: Some(trusted(trusted_value)),
            gateway: Some(GatewayAuth::with_clock(secret, now)),
        }
    }

    #[test]
    fn cluster_requires_a_signature_and_cidr_even_for_loopback() {
        let config = ProxyConfig {
            deployment: DeploymentMode::Cluster,
            trusted: Some(trusted("10.0.0.0/8")),
            gateway: Some(GatewayAuth::with_clock(b"gateway secret", 1_000)),
        };
        let method = Method::GET;
        let uri = Uri::from_static("/api/login");
        let mut unsigned = HeaderMap::new();
        unsigned.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("neha.example"),
        );
        unsigned.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        for peer in [ip([10, 1, 2, 3]), ip([127, 0, 0, 1])] {
            assert_eq!(config.client_ip(peer, &method, &uri, &unsigned), peer);
            assert!(!config.internal_allowed(peer, &method, &uri, &unsigned));
        }

        let signed = signed_headers(
            b"gateway secret",
            1_000,
            "GET",
            "/api/login",
            "neha.example",
        );
        assert_eq!(
            config.client_ip(ip([10, 1, 2, 3]), &method, &uri, &signed),
            ip([203, 0, 113, 7])
        );
        assert_eq!(
            config.client_ip(ip([127, 0, 0, 1]), &method, &uri, &signed),
            ip([127, 0, 0, 1]),
            "loopback is not a Cluster proxy CIDR"
        );
    }

    #[test]
    fn cluster_without_a_gateway_never_trusts_forwarded_values() {
        let config = ProxyConfig {
            deployment: DeploymentMode::Cluster,
            trusted: Some(trusted("10.0.0.0/8")),
            gateway: None,
        };
        let method = Method::GET;
        let uri = Uri::from_static("/api/login");
        let headers = headers("203.0.113.7");
        for peer in [ip([10, 1, 2, 3]), ip([127, 0, 0, 1])] {
            assert_eq!(config.client_ip(peer, &method, &uri, &headers), peer);
            assert!(!config.internal_allowed(peer, &method, &uri, &headers));
        }
    }

    #[test]
    fn delegated_spaces_without_a_gateway_keep_an_empty_proxy_list() {
        let root = ProxyConfig {
            deployment: DeploymentMode::Standalone,
            trusted: Some(trusted("10.0.0.0/8")),
            gateway: None,
        };
        let delegated = root.for_delegated_space();
        assert!(delegated.trusted.is_none());
        assert_eq!(
            delegated.client_ip(
                ip([10, 1, 2, 3]),
                &Method::GET,
                &Uri::from_static("/api/computers/pair"),
                &headers("203.0.113.7"),
            ),
            ip([10, 1, 2, 3])
        );

        let signed_root = ProxyConfig {
            gateway: Some(GatewayAuth::with_clock(b"gateway secret", 1_000)),
            ..root
        };
        let signed_delegated = signed_root.for_delegated_space();
        let signed = signed_headers(
            b"gateway secret",
            1_000,
            "POST",
            "/api/computers/pair",
            "neha.example",
        );
        assert_eq!(
            signed_delegated.client_ip(
                ip([10, 1, 2, 3]),
                &Method::POST,
                &Uri::from_static("/api/computers/pair"),
                &signed,
            ),
            ip([203, 0, 113, 7])
        );
    }

    #[test]
    fn gateway_signature_binds_method_target_and_host() {
        let config = gateway_config(b"gateway secret", 1_000, "10.0.0.0/8");
        let signed = signed_headers(
            b"gateway secret",
            1_000,
            "GET",
            "/api/login?flow=browser",
            "neha.example",
        );
        let peer = ip([10, 1, 2, 3]);
        assert_eq!(
            config.client_ip(
                peer,
                &Method::GET,
                &Uri::from_static("/api/login?flow=browser"),
                &signed,
            ),
            ip([203, 0, 113, 7])
        );
        assert_eq!(
            config.client_ip(
                peer,
                &Method::POST,
                &Uri::from_static("/api/login?flow=browser"),
                &signed,
            ),
            peer
        );
        assert_eq!(
            config.client_ip(
                peer,
                &Method::GET,
                &Uri::from_static("/api/login?flow=changed"),
                &signed,
            ),
            peer
        );
        let mut other_host = signed;
        other_host.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("other.example"),
        );
        assert_eq!(
            config.client_ip(
                peer,
                &Method::GET,
                &Uri::from_static("/api/login?flow=browser"),
                &other_host,
            ),
            peer
        );
    }

    #[test]
    fn gateway_authentication_and_cidr_both_guard_forwarded_addresses() {
        let config = gateway_config(b"gateway secret", 1_000, "10.0.0.0/8");
        let method = Method::GET;
        let uri = Uri::from_static("/api/login");
        let signed = signed_headers(
            b"gateway secret",
            1_000,
            "GET",
            "/api/login",
            "neha.example",
        );
        assert_eq!(
            config.client_ip(ip([10, 1, 2, 3]), &method, &uri, &signed),
            ip([203, 0, 113, 7])
        );
        assert_eq!(
            config.client_ip(ip([192, 0, 2, 1]), &method, &uri, &signed),
            ip([192, 0, 2, 1]),
            "a valid signature does not replace the source CIDR check"
        );

        let mut forged = signed;
        forged.insert(
            super::GATEWAY_SIGNATURE_HEADER,
            HeaderValue::from_str(&format!("t=1000,v={}", "00".repeat(32))).unwrap(),
        );
        assert_eq!(
            config.client_ip(ip([10, 1, 2, 3]), &method, &uri, &forged),
            ip([10, 1, 2, 3])
        );
    }

    #[test]
    fn gateway_signatures_outside_the_clock_window_are_refused() {
        let config = gateway_config(b"gateway secret", 1_000, "10.0.0.0/8");
        let method = Method::GET;
        let uri = Uri::from_static("/api/login");
        for timestamp in [969, 1_031] {
            let headers = signed_headers(
                b"gateway secret",
                timestamp,
                "GET",
                "/api/login",
                "neha.example",
            );
            assert_eq!(
                config.client_ip(ip([10, 1, 2, 3]), &method, &uri, &headers),
                ip([10, 1, 2, 3])
            );
        }
        for timestamp in [970, 1_030] {
            let headers = signed_headers(
                b"gateway secret",
                timestamp,
                "GET",
                "/api/login",
                "neha.example",
            );
            assert_eq!(
                config.client_ip(ip([10, 1, 2, 3]), &method, &uri, &headers),
                ip([203, 0, 113, 7])
            );
        }
    }

    #[test]
    fn the_gateway_crate_signs_requests_the_space_accepts() {
        let secret = b"gateway secret";
        let signer = neha_gateway::GatewaySignature::new(secret);
        let method = Method::POST;
        let uri =
            Uri::from_static("/internal/spaces/01890a5d-ac96-774b-bcce-b302099a8057/wake?x=1");
        let host = "gateway.internal:7337";
        let signed = signer.sign(&method, uri.path_and_query().unwrap().as_str(), host);
        let timestamp = signed
            .split_once(',')
            .and_then(|(timestamp, _)| timestamp.strip_prefix("t="))
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap();
        let verifier = GatewayAuth::with_clock(secret, timestamp);
        let mut headers = HeaderMap::new();
        headers.insert(axum::http::header::HOST, HeaderValue::from_static(host));
        headers.insert(
            super::GATEWAY_SIGNATURE_HEADER,
            HeaderValue::from_str(&signed).unwrap(),
        );
        assert!(verifier.verifies(&method, &uri, &headers));
    }

    #[test]
    fn worker_paths_never_use_forwarded_addresses() {
        let config = gateway_config(b"gateway secret", 1_000, "10.0.0.0/8");
        let method = Method::GET;
        for path in ["/api/computer/socket", "/api/computer/screen"] {
            let uri = Uri::from_static(path);
            let headers = signed_headers(b"gateway secret", 1_000, "GET", path, "neha.example");
            assert_eq!(
                config.client_ip(ip([10, 1, 2, 3]), &method, &uri, &headers),
                ip([10, 1, 2, 3])
            );
            assert!(!config.internal_allowed(ip([10, 1, 2, 3]), &method, &uri, &headers));
        }
    }

    #[test]
    fn internal_routes_require_a_signed_gateway_in_the_cidr() {
        let config = gateway_config(b"gateway secret", 1_000, "10.0.0.0/8");
        let method = Method::POST;
        let uri = Uri::from_static("/internal/spaces/freeze");
        let signed = signed_headers(
            b"gateway secret",
            1_000,
            "POST",
            "/internal/spaces/freeze",
            "neha.example",
        );
        assert!(config.internal_allowed(ip([10, 1, 2, 3]), &method, &uri, &signed));
        assert!(!config.internal_allowed(ip([192, 0, 2, 1]), &method, &uri, &signed));
        let mut forged = signed;
        forged.insert(
            super::GATEWAY_SIGNATURE_HEADER,
            HeaderValue::from_static("t=1000,v=not-a-signature"),
        );
        assert!(!config.internal_allowed(ip([10, 1, 2, 3]), &method, &uri, &forged));
    }

    #[test]
    fn cluster_proxy_lists_reject_hostnames_before_resolution() {
        let error = TrustedProxies::parse_with_mode(
            "proxy.internal",
            crate::config::DeploymentMode::Cluster,
            |_| panic!("a Cluster hostname must not be resolved"),
        )
        .unwrap_err();
        assert!(error.contains("IP addresses or CIDR"));

        let standalone = TrustedProxies::parse_with_mode(
            "proxy.internal",
            crate::config::DeploymentMode::Standalone,
            |_| Ok(vec![ip([192, 0, 2, 9])]),
        )
        .unwrap();
        assert!(standalone.allows(ip([192, 0, 2, 9])));
        assert!(
            TrustedProxies::parse_with_mode(
                "10.0.0.0/8",
                crate::config::DeploymentMode::Cluster,
                |_| unreachable!(),
            )
            .unwrap()
            .allows(ip([10, 1, 2, 3]))
        );
    }

    #[test]
    fn a_list_parses_addresses_ranges_and_hostnames() {
        let proxies = TrustedProxies::parse_with("127.0.0.1, 10.0.0.0/8, proxy.internal", |host| {
            assert_eq!(host, "proxy.internal");
            Ok(vec![ip([192, 0, 2, 9]), ip([198, 51, 100, 4])])
        })
        .unwrap();
        assert!(proxies.allows(ip([127, 0, 0, 1])));
        assert!(proxies.allows(ip([10, 255, 0, 2])));
        assert!(!proxies.allows(ip([11, 0, 0, 2])));
        assert!(proxies.allows(ip([192, 0, 2, 9])));
        assert!(proxies.allows(ip([198, 51, 100, 4])));

        let prefix_of_eight = TrustedProxies::parse_with("10.0.0.0/8", |_| unreachable!()).unwrap();
        assert!(prefix_of_eight.allows(ip([10, 1, 2, 3])));

        let everything = TrustedProxies::parse_with("0.0.0.0/0", |_| unreachable!()).unwrap();
        assert!(everything.allows(ip([192, 0, 2, 1])));
        assert!(!everything.allows("2001:db8::1".parse().unwrap()));

        let one = TrustedProxies::parse_with("192.0.2.9/32", |_| unreachable!()).unwrap();
        assert!(one.allows(ip([192, 0, 2, 9])));
        assert!(!one.allows(ip([192, 0, 2, 8])));

        let one_v6 = TrustedProxies::parse_with("2001:db8::1/128", |_| unreachable!()).unwrap();
        assert!(one_v6.allows("2001:db8::1".parse().unwrap()));
        assert!(!one_v6.allows("2001:db8::2".parse().unwrap()));

        // A mapped address on the configuration side must match the IPv4 peer
        // without slicing a four-byte address with a 128-bit prefix.
        let mapped = TrustedProxies::parse_with("::ffff:10.0.0.1", |_| unreachable!()).unwrap();
        assert!(mapped.allows(ip([10, 0, 0, 1])));
        assert!(!mapped.allows(ip([10, 0, 0, 2])));
        assert!(mapped.allows("::ffff:10.0.0.1".parse().unwrap()));

        let mapped_range =
            TrustedProxies::parse_with("::ffff:10.0.0.0/104", |_| unreachable!()).unwrap();
        assert!(mapped_range.allows(ip([10, 0, 0, 1])));
        assert!(mapped_range.allows(ip([10, 255, 255, 254])));
        assert!(!mapped_range.allows(ip([11, 0, 0, 1])));

        // Host bits outside the prefix name the same network: ::ffff:0:0/80
        // is ::/80, so both must agree about an IPv4 peer and an IPv6 one.
        let mapped_wide = TrustedProxies::parse_with("::ffff:0:0/80", |_| unreachable!()).unwrap();
        let plain_wide = TrustedProxies::parse_with("::/80", |_| unreachable!()).unwrap();
        assert_eq!(
            mapped_wide.allows(ip([10, 0, 0, 1])),
            plain_wide.allows(ip([10, 0, 0, 1]))
        );
        assert!(mapped_wide.allows("::1".parse().unwrap()));
        assert!(plain_wide.allows("::1".parse().unwrap()));
    }

    #[test]
    fn a_prefix_match_uses_only_the_named_bits() {
        let proxies = TrustedProxies::parse_with("192.0.2.0/25", |_| unreachable!()).unwrap();
        assert!(proxies.allows(ip([192, 0, 2, 0])));
        assert!(proxies.allows(ip([192, 0, 2, 127])));
        assert!(!proxies.allows(ip([192, 0, 2, 128])));
        assert!(!proxies.allows(ip([192, 0, 2, 255])));
    }

    #[test]
    fn an_empty_or_unusable_list_is_refused() {
        let empty = TrustedProxies::parse_with(" , ", |_| unreachable!()).unwrap();
        assert!(empty.entries.is_empty());

        assert!(
            TrustedProxies::parse_with("10.0.0.0/33", |_| unreachable!())
                .unwrap_err()
                .contains("prefix")
        );
        assert!(
            TrustedProxies::parse_with("not a host", |_| unreachable!())
                .unwrap_err()
                .contains("not an address")
        );
        assert!(
            TrustedProxies::parse_with("missing.internal", |_| Err(std::io::Error::from(
                std::io::ErrorKind::NotFound
            )))
            .unwrap_err()
            .contains("cannot resolve")
        );

        let many = (0..=64)
            .map(|last| ip([10, 0, 0, last]))
            .collect::<Vec<_>>();
        assert!(
            TrustedProxies::parse_with("many.internal", |_| Ok(many.clone()))
                .unwrap_err()
                .contains("more than")
        );
    }

    #[test]
    fn a_forwarded_address_is_read_only_from_a_trusted_peer() {
        let proxy = ip([127, 0, 0, 1]);
        let remote = ip([10, 9, 9, 9]);
        let client = ip([203, 0, 113, 7]);

        assert_eq!(
            client_ip(proxy, &headers("10.0.0.4, 203.0.113.7"), None),
            client
        );
        assert_eq!(client_ip(remote, &headers("203.0.113.7"), None), remote);
        assert_eq!(client_ip(proxy, &headers("garbage"), None), proxy);
        assert_eq!(
            client_ip(proxy, &headers("203.0.113.7, 127.0.0.1"), None),
            proxy
        );

        let proxies = trusted("10.0.0.1");
        assert_eq!(
            client_ip(ip([10, 0, 0, 1]), &headers("198.51.100.9"), Some(&proxies)),
            ip([198, 51, 100, 9])
        );
        // A dual-stack listener reports the same proxy in its mapped form.
        assert_eq!(
            client_ip(
                "::ffff:10.0.0.1".parse().unwrap(),
                &headers("198.51.100.9"),
                Some(&proxies)
            ),
            ip([198, 51, 100, 9])
        );
        assert_eq!(
            client_ip(
                "::ffff:127.0.0.1".parse().unwrap(),
                &headers("203.0.113.7"),
                None
            ),
            ip([203, 0, 113, 7])
        );
        assert_eq!(
            client_ip(ip([10, 0, 0, 2]), &headers("198.51.100.9"), Some(&proxies)),
            ip([10, 0, 0, 2])
        );
    }

    #[test]
    fn only_the_last_hop_names_the_client() {
        let proxies = trusted("10.0.0.1");
        // A proxy that overwrites the header, as the deployment guide asks.
        assert_eq!(
            client_ip(
                ip([10, 0, 0, 1]),
                &headers("1.1.1.1, 203.0.113.7"),
                Some(&proxies)
            ),
            ip([203, 0, 113, 7])
        );
        // A proxy that forwards a chain unchanged names itself last; the Space
        // must not treat an earlier, client-supplied value as the client.
        assert_eq!(
            client_ip(
                ip([10, 0, 0, 1]),
                &headers("203.0.113.7, 10.0.0.1"),
                Some(&proxies)
            ),
            ip([10, 0, 0, 1])
        );
        assert_eq!(
            client_ip(
                ip([10, 0, 0, 1]),
                &headers("203.0.113.7, garbage"),
                Some(&proxies)
            ),
            ip([10, 0, 0, 1])
        );
    }

    #[test]
    fn a_forwarded_address_survives_several_header_fields() {
        let mut fields = HeaderMap::new();
        fields.append("x-forwarded-for", HeaderValue::from_static("198.51.100.9"));
        fields.append("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        assert_eq!(
            client_ip(ip([127, 0, 0, 1]), &fields, None),
            ip([203, 0, 113, 7])
        );

        let mut invalid = HeaderMap::new();
        invalid.append("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        invalid.append(
            "x-forwarded-for",
            HeaderValue::from_bytes(&[0xFF]).expect("obs-text is a header value"),
        );
        assert_eq!(
            client_ip(ip([127, 0, 0, 1]), &invalid, None),
            ip([127, 0, 0, 1])
        );
    }

    #[test]
    fn a_forwarded_address_drops_readability_wrappers() {
        assert_eq!(
            forwarded_address(" 203.0.113.7 "),
            Some(ip([203, 0, 113, 7]))
        );
        assert_eq!(
            forwarded_address("\"203.0.113.7\""),
            Some(ip([203, 0, 113, 7]))
        );
        assert_eq!(
            forwarded_address("[2001:db8::1]"),
            Some("2001:db8::1".parse().unwrap())
        );
        assert_eq!(
            forwarded_address("::ffff:203.0.113.7"),
            Some(ip([203, 0, 113, 7]))
        );
        assert_eq!(forwarded_address("\"203.0.113.7"), None);
        assert_eq!(forwarded_address("[2001:db8::1"), None);
        assert_eq!(forwarded_address("garbage"), None);
    }
}
