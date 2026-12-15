//! The outbound address policy for configured outbound HTTP endpoints.
//!
//! DNS answers are filtered before reqwest connects, so a name cannot resolve
//! to a private network or a cloud metadata address unless the Operator
//! explicitly allowlisted it or delegated tenant egress to an outbound proxy.
//! Explicit loopback destinations remain available for local development and
//! tests.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The sentence a deployment that reaches public hosts only shows when it
/// refuses a private destination.
const PUBLIC_HOSTS_ONLY: &str =
    "this Space reaches public hosts only; pair a Local Computer for a private network";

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

/// The outbound resolver refused every address returned for a destination.
///
/// `Display` intentionally omits the blocked IP addresses so tenant-facing
/// messages never disclose internal DNS resolution results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboundPolicyError {
    /// The hostname that resolved outside the outbound policy.
    pub host: String,
    /// The resolved addresses rejected by the outbound policy.
    pub blocked: Vec<IpAddr>,
}

impl fmt::Display for OutboundPolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the outbound endpoint resolved to no public or allowlisted address")
    }
}

impl std::error::Error for OutboundPolicyError {}

/// Finds an [`OutboundPolicyError`] anywhere in an error's `source()` chain
/// (including inside a `std::io::Error` custom payload).
pub fn find_policy_error<'a>(
    error: &'a (dyn std::error::Error + 'static),
) -> Option<&'a OutboundPolicyError> {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(err) = current {
        if let Some(policy) = err.downcast_ref::<OutboundPolicyError>() {
            return Some(policy);
        }
        if let Some(io_error) = err.downcast_ref::<std::io::Error>()
            && let Some(inner) = io_error.get_ref()
            && let Some(policy) = find_policy_error(inner)
        {
            return Some(policy);
        }
        current = err.source();
    }
    None
}

/// Resolves only public addresses, plus Operator-allowlisted destinations and
/// optional explicit loopback.
pub struct EgressResolver {
    /// Whether an explicit loopback destination is allowed. A multi-Space
    /// deployment keeps this false: one tenant must not reach the host's
    /// loopback services.
    pub allow_loopback: bool,
    /// Operator-configured CIDR/host exceptions from `NEHA_OUTBOUND_ALLOWLIST`.
    pub allowlist: Arc<[OutboundAllowEntry]>,
}

impl EgressResolver {
    /// Builds a resolver enforcing `allow_loopback` and `allowlist`.
    #[must_use]
    pub fn with_allowlist(allow_loopback: bool, allowlist: Arc<[OutboundAllowEntry]>) -> Self {
        Self {
            allow_loopback,
            allowlist,
        }
    }
}

impl reqwest::dns::Resolve for EgressResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        let allow_loopback = self.allow_loopback;
        let allowlist = Arc::clone(&self.allowlist);
        Box::pin(async move {
            let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|error| -> BoxError { Box::new(error) })?
                .collect();
            if addresses.is_empty() {
                return Err(Box::new(std::io::Error::other(
                    "failed to lookup address information: no addresses returned",
                )) as BoxError);
            }
            let allowed: Vec<SocketAddr> = addresses
                .iter()
                .copied()
                .filter(|address| {
                    permitted_address_with_allowlist(
                        &host,
                        address.ip(),
                        allow_loopback,
                        &allowlist,
                    )
                })
                .collect();
            if allowed.is_empty() {
                return Err(Box::new(OutboundPolicyError {
                    host,
                    blocked: addresses.into_iter().map(|address| address.ip()).collect(),
                }) as BoxError);
            }
            Ok(Box::new(allowed.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Applies the deployment's tenant outbound policy to a `reqwest` client builder.
///
/// - When `NEHA_OUTBOUND_PROXY` is set, every tenant request routes through that
///   proxy (ignoring ambient proxy env vars) and redirects are disabled.
/// - Otherwise, when `allow_private_endpoints` is false, redirects and ambient
///   proxies are disabled and DNS answers are filtered by [`EgressResolver`].
/// - Otherwise, the builder keeps standard outbound reach.
pub fn apply_outbound_policy(
    builder: reqwest::ClientBuilder,
    security: &SecurityPolicy,
    allow_loopback: bool,
) -> Result<reqwest::ClientBuilder, reqwest::Error> {
    if let Some(proxy_url) = security.outbound_proxy.as_deref() {
        return Ok(builder
            .no_proxy()
            .proxy(reqwest::Proxy::all(proxy_url)?)
            .redirect(reqwest::redirect::Policy::none()));
    }
    if !security.allow_private_endpoints {
        return Ok(builder
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(EgressResolver::with_allowlist(
                allow_loopback,
                Arc::clone(&security.outbound_allowlist),
            ))));
    }
    Ok(builder)
}

/// Checks whether a host literal or name is admitted before DNS under `security`.
///
/// `reqwest` connects IP literals without calling its DNS resolver, so callers
/// check literals here. When `NEHA_OUTBOUND_PROXY` is configured or private
/// endpoints are allowed, all hosts pass this pre-check.
#[must_use]
pub fn endpoint_is_allowed(security: &SecurityPolicy, host: &str, allow_loopback: bool) -> bool {
    if security.outbound_proxy.is_some() || security.allow_private_endpoints {
        return true;
    }
    destination_is_allowed_with_allowlist(host, allow_loopback, &security.outbound_allowlist)
}

/// Checks the part of a destination that can be checked before DNS without an
/// allowlist.
#[cfg(test)]
pub(crate) fn destination_is_allowed(host: &str, allow_loopback: bool) -> bool {
    destination_is_allowed_with_allowlist(host, allow_loopback, &[])
}

fn destination_is_allowed_with_allowlist(
    host: &str,
    allow_loopback: bool,
    allowlist: &[OutboundAllowEntry],
) -> bool {
    match bare_host(host).parse::<IpAddr>() {
        Ok(address) => {
            public_address(address)
                || (allow_loopback && address.is_loopback())
                || allowlist.iter().any(|entry| entry.matches_ip(address))
        }
        Err(_) => true,
    }
}

/// Why an outbound TCP destination cannot be dialed.
///
/// A command answers a refusal as invalid input, while a resolution failure
/// means a host that may simply be offline: the caller reports it as
/// unreachable instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboundAddressError {
    message: String,
    refusal: bool,
}

impl OutboundAddressError {
    fn refusal(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            refusal: true,
        }
    }

    fn unresolved(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            refusal: false,
        }
    }

    /// Whether the destination itself was refused: a malformed host or a
    /// private address.
    #[must_use]
    pub fn is_refusal(&self) -> bool {
        self.refusal
    }
}

impl std::fmt::Display for OutboundAddressError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for OutboundAddressError {}

/// Resolves the addresses one outbound TCP connection may dial.
///
/// The host is checked before any lookup, and without private access every
/// resolved address must be public. The caller connects only to the returned
/// addresses, so no resolver can answer a second time between the policy check
/// and the connection.
///
/// # Errors
///
/// Returns [`OutboundAddressError`] when the host is malformed or the policy
/// refuses it, and when a valid host cannot be resolved.
pub async fn resolve_outbound_tcp(
    host: &str,
    port: u16,
    allow_private: bool,
    allowlist: &[OutboundAllowEntry],
) -> Result<Vec<SocketAddr>, OutboundAddressError> {
    /// A resolver has this long before a black-holed name holds the caller.
    const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
    /// One name cannot make the caller try an unbounded address list.
    const MAX_ADDRESSES: usize = 8;
    validate_outbound_host(host)?;
    let name = bare_host(host);
    if !allow_private
        && (local_name(name) || !destination_is_allowed_with_allowlist(host, false, allowlist))
    {
        return Err(OutboundAddressError::refusal(PUBLIC_HOSTS_ONLY));
    }
    let addresses = tokio::time::timeout(LOOKUP_TIMEOUT, tokio::net::lookup_host((name, port)))
        .await
        .map_err(|_| OutboundAddressError::unresolved(format!("cannot resolve {host}: timed out")))?
        .map_err(|error| {
            OutboundAddressError::unresolved(format!("cannot resolve {host}: {error}"))
        })?;
    let addresses: Vec<SocketAddr> = if allow_private {
        addresses.take(MAX_ADDRESSES).collect()
    } else {
        addresses
            .filter(|address| {
                permitted_address_with_allowlist(name, address.ip(), false, allowlist)
            })
            .take(MAX_ADDRESSES)
            .collect()
    };
    if addresses.is_empty() {
        return Err(OutboundAddressError::refusal(PUBLIC_HOSTS_ONLY));
    }

    Ok(addresses)
}

/// Checks the host spelling shared by the policy and recorded SSH settings.
///
/// # Errors
///
/// Returns [`OutboundAddressError`] naming the spelling problem.
pub fn validate_outbound_host(host: &str) -> Result<(), OutboundAddressError> {
    if host.is_empty() {
        return Err(OutboundAddressError::refusal("the host is empty"));
    }
    if host.len() > 253 {
        return Err(OutboundAddressError::refusal(
            "the host is longer than 253 bytes",
        ));
    }
    if host
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(OutboundAddressError::refusal(
            "the host contains whitespace or control characters",
        ));
    }

    Ok(())
}

/// Whether a name resolves to the local machine by definition.
fn local_name(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost")
}

fn permitted_address_with_allowlist(
    name: &str,
    address: IpAddr,
    allow_loopback: bool,
    allowlist: &[OutboundAllowEntry],
) -> bool {
    public_address(address)
        || (allow_loopback && explicit_loopback(name) && address.is_loopback())
        || allowlist
            .iter()
            .any(|entry| entry.matches_host(name) || entry.matches_ip(address))
}

#[cfg(test)]
fn permitted_address(name: &str, address: IpAddr, allow_loopback: bool) -> bool {
    permitted_address_with_allowlist(name, address, allow_loopback, &[])
}

fn explicit_loopback(host: &str) -> bool {
    let host = bare_host(host);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

fn bare_host(host: &str) -> &str {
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

fn public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => public_ipv4(address),
        IpAddr::V6(address) => {
            if let Some(address) = address.to_ipv4_mapped() {
                return public_ipv4(address);
            }
            // Start from global unicast (2000::/3), then remove the special
            // ranges inside it. Site-local fec0::/10 and discard-only 100::/64
            // are outside global unicast and therefore already refused.
            let segments = address.segments();
            if segments[0] & 0xe000 != 0x2000 {
                return false;
            }
            !((segments[0] == 0x2001
                && (segments[1] == 0x0db8
                    || segments[1] == 0x0000
                    || segments[1] == 0x0002
                    || (segments[1] & 0xfff0) == 0x0010
                    || (segments[1] & 0xfff0) == 0x0020))
                || segments[0] == 0x2002
                || (segments[0] == 0x3fff && (segments[1] & 0xf000) == 0))
        }
    }
}

/// The IPv4 ranges that are not globally routable. This is deliberately
/// explicit: a resolver result and a literal take the same path.
fn public_ipv4(address: Ipv4Addr) -> bool {
    let octets = address.octets();
    let shared = octets[0] == 100 && (64..=127).contains(&octets[1]);
    let protocol = octets[0] == 192 && octets[1] == 0 && (octets[2] == 0 || octets[2] == 2);
    let benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
    let documentation = (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113);
    let relay = octets[0] == 192 && octets[1] == 88 && octets[2] == 99;
    !(octets[0] == 0
        || octets[0] == 10
        || octets[0] == 127
        || shared
        || (octets[0] == 169 && octets[1] == 254)
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168)
        || protocol
        || benchmark
        || documentation
        || relay
        || octets[0] >= 224)
}

/// Policy flags controlling private network egress, stdio MCP execution, and
/// account sign-in identifiers.
#[derive(Clone, PartialEq, Eq)]
pub struct SecurityPolicy {
    /// Whether an Account signs in with an email address. Local deployments
    /// sign in with a username instead.
    pub require_email: bool,
    /// Whether this deployment may install and launch a local stdio MCP
    /// server. A containerized or multi-Space deployment keeps no supported
    /// local-process sandbox, so neither may.
    pub allow_stdio_mcp: bool,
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
            .field("allow_stdio_mcp", &self.allow_stdio_mcp)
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
    /// Providers, keeping the sign-in and `stdio` MCP rules unchanged.
    #[must_use]
    pub fn trusted_operator(&self) -> Self {
        Self {
            require_email: self.require_email,
            allow_stdio_mcp: self.allow_stdio_mcp,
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
            allow_stdio_mcp: true,
            allow_private_endpoints: true,
            outbound_proxy: None,
            outbound_allowlist: Arc::from([]),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        OutboundAllowEntry, OutboundPolicyError, SecurityPolicy, destination_is_allowed,
        endpoint_is_allowed, find_policy_error, permitted_address,
        permitted_address_with_allowlist, public_address, resolve_outbound_tcp,
    };

    #[test]
    fn the_address_policy_refuses_non_public_ranges() {
        for address in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "192.0.0.1",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "192.88.99.1",
            "0.0.0.0",
            "224.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fec0::1",
            "100::1",
            "2001:db8::1",
            "2001::1",
            "2001:2::1",
            "2001:10::1",
            "2001:20::1",
            "2002::1",
            "3fff::1",
            "64:ff9b::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
        ] {
            let address = address.parse().unwrap();
            assert!(!public_address(address), "{address} must not be public");
        }
        for address in [
            "1.1.1.1",
            "8.8.8.8",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
        ] {
            let address = address.parse().unwrap();
            assert!(public_address(address), "{address} must be public");
        }
    }

    #[test]
    fn loopback_is_allowed_only_for_an_explicit_destination() {
        let loopback = "127.0.0.1".parse().unwrap();
        assert!(permitted_address("127.0.0.1", loopback, true));
        assert!(permitted_address("localhost", loopback, true));
        assert!(!permitted_address("127.0.0.1", loopback, false));
        assert!(!permitted_address("service.example.com", loopback, true));

        let private = "10.0.0.1".parse().unwrap();
        assert!(!permitted_address("localhost", private, true));
        assert!(!destination_is_allowed("10.0.0.1", true));
        assert!(!destination_is_allowed("169.254.169.254", true));
        assert!(!destination_is_allowed("[::ffff:127.0.0.1]", true));
        assert!(destination_is_allowed("127.0.0.1", true));
        assert!(!destination_is_allowed("127.0.0.1", false));
        assert!(destination_is_allowed("localhost", true));
        assert!(destination_is_allowed("service.example.com", true));
    }

    #[tokio::test]
    async fn a_public_only_policy_refuses_a_private_destination_before_resolving_it() {
        for host in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.169.254",
            "localhost",
            "[::1]",
            "",
            "bad host",
            "host\nname",
        ] {
            let error = resolve_outbound_tcp(host, 22, false, &[])
                .await
                .expect_err(host);
            assert!(error.is_refusal(), "{host} must be refused");
        }
    }

    #[tokio::test]
    async fn private_access_resolves_an_explicit_loopback_address() {
        let addresses = resolve_outbound_tcp("127.0.0.1", 2222, true, &[])
            .await
            .unwrap();
        assert!(addresses.contains(&"127.0.0.1:2222".parse().unwrap()));

        let addresses = resolve_outbound_tcp("[::1]", 2222, true, &[])
            .await
            .unwrap();
        assert!(addresses.contains(&"[::1]:2222".parse().unwrap()));
    }

    #[tokio::test]
    async fn an_allowlisted_private_destination_is_admitted_under_a_public_only_policy() {
        let entries = [OutboundAllowEntry::parse("127.0.0.1").unwrap()];
        let addresses = resolve_outbound_tcp("127.0.0.1", 2222, false, &entries)
            .await
            .expect("an allowlisted address is admitted");
        assert!(addresses.contains(&"127.0.0.1:2222".parse().unwrap()));

        // The same address is refused when the policy names no exception for it.
        let error = resolve_outbound_tcp("127.0.0.1", 2222, false, &[])
            .await
            .expect_err("no exception admits it");
        assert!(error.is_refusal(), "the refusal is a policy answer");
    }

    #[test]
    fn allowlist_admits_matching_cidrs_and_hosts_while_blocking_other_private_ranges() {
        let entries: Arc<[OutboundAllowEntry]> = Arc::from(vec![
            OutboundAllowEntry::parse("10.20.1.5/16").unwrap(),
            OutboundAllowEntry::parse("192.168.50.7").unwrap(),
            OutboundAllowEntry::parse("198.18.0.0/15").unwrap(),
            OutboundAllowEntry::parse("fd00:1::/32").unwrap(),
            OutboundAllowEntry::parse("fd00:2::9/128").unwrap(),
            OutboundAllowEntry::parse("mcp.corp.internal").unwrap(),
            OutboundAllowEntry::parse("*.llm.internal").unwrap(),
        ]);
        let security = SecurityPolicy {
            allow_private_endpoints: false,
            outbound_allowlist: Arc::clone(&entries),
            ..SecurityPolicy::default()
        };

        assert!(endpoint_is_allowed(&security, "10.20.5.9", false));
        assert!(endpoint_is_allowed(&security, "192.168.50.7", false));
        assert!(!endpoint_is_allowed(&security, "192.168.50.8", false));
        assert!(endpoint_is_allowed(&security, "[::ffff:10.20.5.9]", false));
        assert!(endpoint_is_allowed(&security, "[fd00:1::42]", false));
        assert!(endpoint_is_allowed(&security, "[fd00:2::9]", false));
        assert!(!endpoint_is_allowed(&security, "[fd00:2::10]", false));
        assert!(!endpoint_is_allowed(&security, "10.21.0.1", false));
        assert!(!endpoint_is_allowed(&security, "169.254.169.254", false));
        assert!(!endpoint_is_allowed(&security, "127.0.0.1", false));

        // Prefix length 0 matches every address in that family without shift overflow.
        let any_v4 = OutboundAllowEntry::parse("0.0.0.0/0").unwrap();
        assert!(any_v4.matches_ip("10.0.0.1".parse().unwrap()));
        let any_v6 = OutboundAllowEntry::parse("::/0").unwrap();
        assert!(any_v6.matches_ip("fd00::1".parse().unwrap()));

        // Fake-IP resolution for a public domain matches the CIDR entry.
        assert!(permitted_address_with_allowlist(
            "api.deepseek.com",
            "198.18.0.9".parse().unwrap(),
            false,
            &entries,
        ));
        // Explicitly allowlisted hostnames and wildcard subdomains admit private resolutions.
        assert!(permitted_address_with_allowlist(
            "MCP.CORP.INTERNAL.",
            "172.18.0.4".parse().unwrap(),
            false,
            &entries,
        ));
        assert!(permitted_address_with_allowlist(
            "vllm.llm.internal",
            "192.168.10.2".parse().unwrap(),
            false,
            &entries,
        ));
        // Bare suffix and unrelated prefix do not match `*.llm.internal`.
        assert!(!permitted_address_with_allowlist(
            "llm.internal",
            "192.168.10.2".parse().unwrap(),
            false,
            &entries,
        ));
        assert!(!permitted_address_with_allowlist(
            "evilllm.internal",
            "192.168.10.2".parse().unwrap(),
            false,
            &entries,
        ));
        // Non-allowlisted domain resolving to cloud metadata stays blocked.
        assert!(!permitted_address_with_allowlist(
            "attacker.example",
            "169.254.169.254".parse().unwrap(),
            false,
            &entries,
        ));
    }

    #[test]
    fn allowlist_parser_rejects_malformed_entries() {
        for bad in [
            "",
            "   ",
            "10.0.0.0/33",
            "fd00::/129",
            "10.0.0.0/8/16",
            "http://mcp.internal",
            "mcp.internal:8080",
            "*.a*b.internal",
            "*.",
            "-bad.internal",
            "127.0.0.1.",
        ] {
            assert!(
                OutboundAllowEntry::parse(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn outbound_proxy_delegates_pre_dns_checks_to_the_proxy() {
        let security = SecurityPolicy {
            allow_private_endpoints: false,
            outbound_proxy: Some(Arc::from("http://proxy-user:proxy-pass@egress-proxy:3128")),
            ..SecurityPolicy::default()
        };
        assert!(endpoint_is_allowed(&security, "10.0.0.5", false));
        assert!(endpoint_is_allowed(&security, "127.0.0.1", false));
        let debug = format!("{security:?}");
        assert!(!debug.contains("proxy-pass"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn policy_error_display_hides_resolved_ips_and_is_discoverable_in_chain() {
        let inner = OutboundPolicyError {
            host: "api.deepseek.com".to_owned(),
            blocked: vec!["198.18.0.9".parse().unwrap()],
        };
        assert!(!inner.to_string().contains("198.18.0.9"));
        let wrapped = std::io::Error::other(inner.clone());
        let found = find_policy_error(&wrapped).expect("policy error in source chain");
        assert_eq!(found, &inner);
    }
}
