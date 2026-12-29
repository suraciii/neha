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

use http::header::HOST;
use http::{HeaderMap, Method, Uri};
use neha::cluster::{GATEWAY_SIGNATURE_HEADER, GatewaySignature};
use neha::deployment::DeploymentMode;

/// Returns whether a request carries a header a proxy adds.
///
/// A direct loopback request carries none of these. A proxy that terminates
/// TLS or forwards a remote connection marks the request, so a route that may
/// serve only this machine can refuse both a forwarded peer address and a
/// relayed request whose TCP peer happens to be loopback.
#[must_use]
pub fn has_forwarding_marker(headers: &HeaderMap) -> bool {
    [
        "forwarded",
        "via",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-forwarded-port",
        "x-real-ip",
        "x-client-ip",
        "cf-connecting-ip",
        "true-client-ip",
        "fly-client-ip",
        "fastly-client-ip",
    ]
    .iter()
    .any(|name| headers.contains_key(*name))
}

/// The most proxies one Space may name.
const MAX_PROXIES: usize = 64;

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
    signature: Arc<GatewaySignature>,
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
        let target = uri
            .path_and_query()
            .map_or_else(|| uri.path().to_owned(), |value| value.as_str().to_owned());
        Some(self.signature.sign(method.as_str(), &target, host))
    }

    /// Reads `NEHA_GATEWAY_SECRET` from a caller-supplied environment lookup;
    /// absent keeps the existing proxy behavior.
    pub(crate) fn from_env_lookup(
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Option<Self>, String> {
        let Some(value) = lookup("NEHA_GATEWAY_SECRET") else {
            return Ok(None);
        };
        let value = value
            .to_str()
            .ok_or_else(|| "NEHA_GATEWAY_SECRET is not UTF-8".to_owned())?;
        if value.is_empty() {
            return Err("NEHA_GATEWAY_SECRET must not be empty".to_owned());
        }
        Ok(Some(Self {
            signature: Arc::new(GatewaySignature::with_clock_fn(
                value.as_bytes().to_vec(),
                Arc::new(crate::clock::unix_seconds_now),
            )),
        }))
    }

    /// Builds a verifier with a controllable clock for deterministic tests.
    #[cfg(test)]
    fn with_clock(secret: &[u8], now: i64) -> Self {
        Self {
            signature: Arc::new(GatewaySignature::with_clock(secret, now)),
        }
    }

    /// Returns whether one request carries a valid, timely Gateway signature.
    fn verifies(&self, method: &Method, uri: &Uri, headers: &HeaderMap) -> bool {
        let Some(host) = headers.get(HOST).and_then(|value| value.to_str().ok()) else {
            return false;
        };
        let Some(value) = headers
            .get(GATEWAY_SIGNATURE_HEADER)
            .and_then(|value| value.to_str().ok())
        else {
            return false;
        };
        let target = uri
            .path_and_query()
            .map_or_else(|| uri.path().to_owned(), |value| value.as_str().to_owned());
        self.signature.verify(method.as_str(), &target, host, value)
    }
}

/// The proxy trust configuration of one listener.
#[derive(Clone, Debug)]
pub struct ProxyConfig {
    deployment: DeploymentMode,
    trusted: Option<TrustedProxies>,
    gateway: Option<GatewayAuth>,
    exempt_paths: &'static [&'static str],
}

impl ProxyConfig {
    /// Marks paths that always use the direct TCP peer (never `X-Forwarded-For`
    /// and never admitted as internal Gateway control routes).
    #[must_use]
    pub fn with_exempt_paths(mut self, paths: &'static [&'static str]) -> Self {
        self.exempt_paths = paths;
        self
    }

    /// Builds the loopback-only policy used by independently opened test runtimes.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn local_for_test() -> Self {
        Self {
            deployment: DeploymentMode::Local,
            trusted: None,
            gateway: None,
            exempt_paths: &[],
        }
    }

    /// Builds a direct Standalone proxy policy without process-wide environment state.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn standalone_for_test() -> Self {
        Self {
            deployment: DeploymentMode::Standalone,
            trusted: None,
            gateway: None,
            exempt_paths: &[],
        }
    }

    /// Builds the loopback-only policy with a Gateway secret, for wake tests
    /// that must not switch the deployment to Cluster.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn local_with_gateway_for_test(secret: &str) -> Self {
        Self {
            deployment: DeploymentMode::Local,
            trusted: None,
            gateway: Some(GatewayAuth {
                signature: Arc::new(GatewaySignature::with_clock_fn(
                    secret.as_bytes().to_vec(),
                    Arc::new(crate::clock::unix_seconds_now),
                )),
            }),
            exempt_paths: &[],
        }
    }

    /// Builds a signed Cluster policy without process-wide environment state.
    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn cluster_for_test(secret: &str, trusted: &str) -> Result<Self, String> {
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
                signature: Arc::new(GatewaySignature::with_clock_fn(
                    secret.as_bytes().to_vec(),
                    Arc::new(crate::clock::unix_seconds_now),
                )),
            }),
            exempt_paths: &[],
        })
    }

    /// Signs one internal Gateway request when Gateway authentication is configured.
    pub fn sign_internal(&self, method: &Method, uri: &Uri, host: &str) -> Option<String> {
        self.gateway
            .as_ref()
            .and_then(|gateway| gateway.sign(method, uri, host))
    }

    /// Reads the proxy and Gateway settings for one deployment mode.
    pub fn from_env(deployment: DeploymentMode) -> Result<Self, String> {
        Self::from_env_lookup(deployment, |name| std::env::var_os(name))
    }

    /// Reads the proxy and Gateway settings for one deployment mode from a
    /// caller-supplied environment lookup.
    pub fn from_env_lookup(
        deployment: DeploymentMode,
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, String> {
        let trusted = TrustedProxies::from_env_lookup(deployment, &mut lookup)?;
        let gateway = GatewayAuth::from_env_lookup(&mut lookup)?;
        if deployment.is_cluster() && gateway.is_none() {
            return Err("Cluster deployments require NEHA_GATEWAY_SECRET".to_owned());
        }
        Ok(Self {
            deployment,
            trusted,
            gateway,
            exempt_paths: &[],
        })
    }

    /// Returns the deployment this policy was validated for.
    #[must_use]
    pub fn deployment(&self) -> DeploymentMode {
        self.deployment
    }

    /// Returns the policy for a delegated Space listener.
    ///
    /// Delegated Spaces sit behind the same reverse proxy or signed Gateway as
    /// the root listener, so they share its trusted-proxy configuration.
    pub fn for_delegated_space(&self) -> Self {
        self.clone()
    }

    /// Returns the client address, trusting forwarded values only from a
    /// configured proxy: a signed Gateway in its ranges, or an address named
    /// in the trusted-proxy configuration.
    ///
    /// A loopback peer is not trusted by default. A process inside a sandbox
    /// shares the machine's loopback, so trusting it would let that process
    /// choose the address a sign-in attempt counts against.
    pub fn client_ip(
        &self,
        peer: IpAddr,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> IpAddr {
        let peer = canonical(peer);
        if self.exempt_paths.contains(&uri.path()) {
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
            DeploymentMode::Local | DeploymentMode::Standalone => self
                .trusted
                .as_ref()
                .is_some_and(|trusted| trusted.allows(peer)),
        };
        if !trusted_peer {
            return peer;
        }
        forwarded_address_from(headers, self.trusted.as_ref()).unwrap_or(peer)
    }

    /// Returns whether an internal control request may pass the proxy gate.
    #[must_use]
    pub fn internal_allowed(
        &self,
        peer: IpAddr,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> bool {
        if self.exempt_paths.contains(&uri.path()) {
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

impl TrustedProxies {
    /// Reads the proxies from `NEHA_TRUSTED_PROXIES` through a caller-supplied
    /// environment lookup.
    ///
    /// The value is a comma-separated list of addresses, CIDR ranges, or
    /// hostnames. A hostname is resolved once, at start. An unset or empty
    /// value trusts no proxy; anything else refuses the start when it cannot
    /// be used.
    pub(crate) fn from_env_lookup(
        deployment: DeploymentMode,
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Option<Self>, String> {
        let Some(value) = lookup("NEHA_TRUSTED_PROXIES") else {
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
    neha::cluster::canonical_ip(address)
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

    use http::header::HOST;
    use http::{HeaderMap, HeaderValue, Method, Uri};
    use neha::deployment::DeploymentMode;

    use super::{
        GatewayAuth, ProxyConfig, TrustedProxies, forwarded_address, has_forwarding_marker,
    };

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
            exempt_paths: &[],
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
        let signature = neha::cluster::GatewaySignature::with_clock(secret, timestamp)
            .sign(method, target, host);
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_str(host).unwrap());
        headers.insert(
            super::GATEWAY_SIGNATURE_HEADER,
            HeaderValue::from_str(&signature).unwrap(),
        );
        headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        headers
    }

    fn gateway_config(secret: &[u8], now: i64, trusted_value: &str) -> ProxyConfig {
        ProxyConfig {
            deployment: DeploymentMode::Standalone,
            trusted: Some(trusted(trusted_value)),
            gateway: Some(GatewayAuth::with_clock(secret, now)),
            exempt_paths: &[],
        }
    }

    #[test]
    fn every_proxy_forwarding_marker_is_recognized() {
        for name in [
            "forwarded",
            "via",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-forwarded-proto",
            "x-forwarded-port",
            "x-real-ip",
            "x-client-ip",
            "cf-connecting-ip",
            "true-client-ip",
            "fly-client-ip",
            "fastly-client-ip",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(name, HeaderValue::from_static("1"));
            assert!(has_forwarding_marker(&headers), "{name}");
        }
        assert!(!has_forwarding_marker(&HeaderMap::new()));
    }

    #[test]
    fn cluster_requires_a_signature_and_cidr_even_for_loopback() {
        let config = ProxyConfig {
            deployment: DeploymentMode::Cluster,
            trusted: Some(trusted("10.0.0.0/8")),
            gateway: Some(GatewayAuth::with_clock(b"gateway secret", 1_000)),
            exempt_paths: &[],
        };
        let method = Method::GET;
        let uri = Uri::from_static("/api/login");
        let mut unsigned = HeaderMap::new();
        unsigned.insert(HOST, HeaderValue::from_static("neha.example"));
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
            exempt_paths: &[],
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
    fn delegated_spaces_inherit_the_root_listeners_proxy_policy() {
        let root = ProxyConfig {
            deployment: DeploymentMode::Standalone,
            trusted: Some(trusted("10.0.0.0/8")),
            gateway: None,
            exempt_paths: &[],
        };
        let delegated = root.for_delegated_space();
        assert!(delegated.trusted.is_some());
        assert_eq!(
            delegated.client_ip(
                ip([10, 1, 2, 3]),
                &Method::GET,
                &Uri::from_static("/api/computers/pair"),
                &headers("203.0.113.7"),
            ),
            ip([203, 0, 113, 7])
        );
        // Untrusted peers still cannot spoof X-Forwarded-For on delegated Spaces.
        assert_eq!(
            delegated.client_ip(
                ip([198, 51, 100, 9]),
                &Method::GET,
                &Uri::from_static("/api/computers/pair"),
                &headers("203.0.113.7"),
            ),
            ip([198, 51, 100, 9])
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
        other_host.insert(HOST, HeaderValue::from_static("other.example"));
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
    fn a_signature_from_the_shared_signer_passes_the_space_verifier() {
        let secret = b"gateway secret";
        let signer = neha::cluster::GatewaySignature::with_clock_fn(
            secret.to_vec(),
            std::sync::Arc::new(crate::clock::unix_seconds_now),
        );
        let method = Method::POST;
        let uri =
            Uri::from_static("/internal/spaces/01890a5d-ac96-774b-bcce-b302099a8057/wake?x=1");
        let host = "gateway.internal:7337";
        let signed = signer.sign(
            method.as_str(),
            uri.path_and_query().unwrap().as_str(),
            host,
        );
        let timestamp = signed
            .split_once(',')
            .and_then(|(timestamp, _)| timestamp.strip_prefix("t="))
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap();
        let verifier = GatewayAuth::with_clock(secret, timestamp);
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_static(host));
        headers.insert(
            super::GATEWAY_SIGNATURE_HEADER,
            HeaderValue::from_str(&signed).unwrap(),
        );
        assert!(verifier.verifies(&method, &uri, &headers));
    }

    #[test]
    fn exempt_paths_never_use_forwarded_addresses() {
        let config = gateway_config(b"gateway secret", 1_000, "10.0.0.0/8")
            .with_exempt_paths(&["/direct/socket", "/direct/stream"]);
        let method = Method::GET;
        for path in ["/direct/socket", "/direct/stream"] {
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
        let error =
            TrustedProxies::parse_with_mode("proxy.internal", DeploymentMode::Cluster, |_| {
                panic!("a Cluster hostname must not be resolved")
            })
            .unwrap_err();
        assert!(error.contains("IP addresses or CIDR"));

        let standalone =
            TrustedProxies::parse_with_mode("proxy.internal", DeploymentMode::Standalone, |_| {
                Ok(vec![ip([192, 0, 2, 9])])
            })
            .unwrap();
        assert!(standalone.allows(ip([192, 0, 2, 9])));
        assert!(
            TrustedProxies::parse_with_mode(
                "10.0.0.0/8",
                DeploymentMode::Cluster,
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

        // A loopback peer is a process on the Space's own machine — including
        // a sandboxed one. Without an explicit trusted proxy it names only
        // itself, exactly like any other untrusted peer.
        assert_eq!(
            client_ip(proxy, &headers("10.0.0.4, 203.0.113.7"), None),
            proxy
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
            proxy
        );
        assert_eq!(
            client_ip(ip([10, 0, 0, 2]), &headers("198.51.100.9"), Some(&proxies)),
            ip([10, 0, 0, 2])
        );

        // A single-host reverse proxy on loopback is configured explicitly:
        // naming 127.0.0.1 (or ::1) in NEHA_TRUSTED_PROXIES restores the
        // forwarded address, and nothing else does.
        let loopback = TrustedProxies::parse_with("127.0.0.1, ::1", |_| unreachable!()).unwrap();
        assert_eq!(
            client_ip(proxy, &headers("203.0.113.7"), Some(&loopback)),
            client
        );
        assert_eq!(
            client_ip(
                "::ffff:127.0.0.1".parse().unwrap(),
                &headers("203.0.113.7"),
                Some(&loopback)
            ),
            client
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
        let proxies = trusted("10.0.0.1");
        let mut fields = HeaderMap::new();
        fields.append("x-forwarded-for", HeaderValue::from_static("198.51.100.9"));
        fields.append("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        assert_eq!(
            client_ip(ip([10, 0, 0, 1]), &fields, Some(&proxies)),
            ip([203, 0, 113, 7])
        );

        let mut invalid = HeaderMap::new();
        invalid.append("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        invalid.append(
            "x-forwarded-for",
            HeaderValue::from_bytes(&[0xFF]).expect("obs-text is a header value"),
        );
        assert_eq!(
            client_ip(ip([10, 0, 0, 1]), &invalid, Some(&proxies)),
            ip([10, 0, 0, 1])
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
