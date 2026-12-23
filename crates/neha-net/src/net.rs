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

use neha::config::bare_host;

pub use neha::config::{OutboundAllowEntry, SecurityPolicy};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The sentence a deployment that reaches public hosts only shows when it
/// refuses a private destination.
const PUBLIC_HOSTS_ONLY: &str =
    "this Space reaches public hosts only; pair a Local Computer for a private network";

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

/// Applies the dedicated `web_fetch` egress policy to a `reqwest` client.
///
/// Unlike the general Provider policy, this always disables automatic
/// redirects and refuses loopback, unspecified, multicast, link-local, and
/// cloud-metadata destinations, even in Local mode or through an Operator
/// proxy. Local mode keeps ambient proxies and private/Fake-IP destinations;
/// strict mode disables ambient proxies and admits only public or explicitly
/// allowlisted addresses. The Fetch caller still validates every redirect and
/// performs a DNS preflight because a proxy resolves destination names itself.
pub fn apply_web_fetch_policy(
    builder: reqwest::ClientBuilder,
    security: &SecurityPolicy,
) -> Result<reqwest::ClientBuilder, reqwest::Error> {
    let resolver =
        WebFetchResolver::with_proxy_hosts(security.clone(), web_policy_proxy_hosts(security));
    apply_web_resolver_policy(builder, security, resolver)
}

/// Applies the standalone-search egress policy to a `reqwest` client.
///
/// Search follows the same proxy and redirect rules as Fetch, but a Local
/// deployment may explicitly configure a loopback SearXNG instance. Cloud
/// metadata remains forbidden in every mode, including through a proxy. The
/// caller performs a separate [`WebFetchResolver::for_search`] preflight
/// because a proxy resolves destination names itself.
pub fn apply_web_search_policy(
    builder: reqwest::ClientBuilder,
    security: &SecurityPolicy,
) -> Result<reqwest::ClientBuilder, reqwest::Error> {
    let resolver =
        WebFetchResolver::with_mode(security.clone(), web_policy_proxy_hosts(security), true);
    apply_web_resolver_policy(builder, security, resolver)
}

fn web_policy_proxy_hosts(security: &SecurityPolicy) -> Vec<String> {
    let mut proxy_hosts = Vec::new();
    if let Some(proxy) = security.outbound_proxy.as_deref() {
        push_proxy_host(&mut proxy_hosts, proxy);
    } else if security.allow_private_endpoints {
        // Local mode keeps reqwest's ambient proxy support. Those proxy hosts
        // may themselves be loopback/private; only their dial addresses are
        // exempt, never a web destination with the same name.
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            if let Ok(proxy) = std::env::var(key) {
                push_proxy_host(&mut proxy_hosts, &proxy);
            }
        }
    }
    proxy_hosts
}

fn apply_web_resolver_policy(
    builder: reqwest::ClientBuilder,
    security: &SecurityPolicy,
    resolver: WebFetchResolver,
) -> Result<reqwest::ClientBuilder, reqwest::Error> {
    let builder = builder
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(resolver));
    if let Some(proxy_url) = security.outbound_proxy.as_deref() {
        return Ok(builder.no_proxy().proxy(reqwest::Proxy::all(proxy_url)?));
    }
    if !security.allow_private_endpoints {
        return Ok(builder.no_proxy());
    }
    Ok(builder)
}

/// Checks the destination spelling that can be checked before DNS.
///
/// A hostname is admitted here and filtered again by [`WebFetchResolver`].
/// IP literals bypass `reqwest`'s resolver, so dangerous and strict-mode
/// private literals are refused here. An Operator proxy never bypasses this
/// check.
#[must_use]
pub fn web_fetch_host_allowed(security: &SecurityPolicy, host: &str) -> bool {
    let host = normalize_web_fetch_host(host);
    if host.is_empty() || local_name(&host) {
        return false;
    }
    match host.parse::<IpAddr>() {
        Ok(address) => web_fetch_address_allowed(security, address),
        Err(_) => true,
    }
}

/// DNS resolver dedicated to built-in Fetch and standalone Search.
///
/// The resolver drops dangerous answers before `reqwest` connects. In strict
/// mode every retained answer is public or Operator-allowlisted; Local mode
/// keeps private and Clash/Mihomo Fake-IP answers while still refusing the
/// metadata ranges. Fetch also refuses loopback; standalone Search admits it
/// only through [`Self::for_search`]. [`Self::resolve_allowed`] is also the
/// caller's destination preflight, including when a proxy owns DNS.
#[derive(Clone)]
pub struct WebFetchResolver {
    security: SecurityPolicy,
    /// Operator or ambient proxy hosts, which must remain reachable even when
    /// they sit on loopback/private infrastructure. Destination preflight uses
    /// [`Self::new`] without these exceptions; reqwest resolves them only to
    /// dial a proxy.
    proxy_hosts: Vec<String>,
    /// Standalone Search may name loopback in Local mode; Fetch never does.
    allow_local_loopback: bool,
    /// A proxy owns destination DNS, so every preflight answer must be allowed.
    proxy_dns: bool,
}

impl WebFetchResolver {
    /// Builds a resolver under `security`.
    #[must_use]
    pub fn new(security: SecurityPolicy) -> Self {
        Self::with_mode(security, Vec::new(), false)
    }

    /// Builds a standalone-search preflight resolver.
    ///
    /// Unlike Fetch, Local mode admits loopback destinations so an Operator can
    /// configure a SearXNG process on the same host. Metadata is still refused.
    #[must_use]
    pub fn for_search(security: SecurityPolicy) -> Self {
        Self::with_mode(security, Vec::new(), true)
    }

    fn with_mode(
        security: SecurityPolicy,
        proxy_hosts: Vec<String>,
        allow_local_loopback: bool,
    ) -> Self {
        let proxy_dns = security.outbound_proxy.is_some()
            || (security.allow_private_endpoints && !web_policy_proxy_hosts(&security).is_empty());
        Self {
            security,
            proxy_hosts,
            allow_local_loopback,
            proxy_dns,
        }
    }

    fn with_proxy_hosts(security: SecurityPolicy, proxy_hosts: Vec<String>) -> Self {
        Self::with_mode(security, proxy_hosts, false)
    }

    fn address_allowed(&self, host: &str, address: IpAddr) -> bool {
        if self.allow_local_loopback {
            web_search_address_allowed_for_host(&self.security, host, address)
        } else {
            web_fetch_address_allowed_for_host(&self.security, host, address)
        }
    }

    /// Resolves `host` and returns only destinations admitted by the Fetch
    /// policy. Dangerous destination answers are never returned. A proxy's own
    /// dial host configured internally by [`apply_web_fetch_policy`] may be
    /// loopback/private, but cloud metadata remains forbidden.
    pub async fn resolve_allowed(&self, host: &str) -> Result<Vec<IpAddr>, OutboundPolicyError> {
        let host = normalize_web_fetch_host(host);
        let is_proxy = self.proxy_hosts.iter().any(|proxy| proxy == &host);
        if !is_proxy
            && (host.is_empty()
                || host.len() > 253
                || (!self.allow_local_loopback && local_name(&host)))
        {
            return Err(OutboundPolicyError {
                host,
                blocked: Vec::new(),
            });
        }
        if let Ok(address) = host.parse::<IpAddr>() {
            // A proxy's own dial host may be loopback/private, but cloud
            // metadata remains forbidden in every deployment shape.
            if web_fetch_metadata_address(address) {
                return Err(OutboundPolicyError {
                    host,
                    blocked: vec![address],
                });
            }
            if is_proxy || self.address_allowed(&host, address) {
                return Ok(vec![address]);
            }
            return Err(OutboundPolicyError {
                host,
                blocked: vec![address],
            });
        }
        let addresses: Vec<IpAddr> = tokio::net::lookup_host((host.as_str(), 0))
            .await
            .map_err(|_| OutboundPolicyError {
                host: host.clone(),
                blocked: Vec::new(),
            })?
            .map(|address| address.ip())
            .collect();
        self.filter_resolved_addresses(&host, addresses, is_proxy)
    }

    fn filter_resolved_addresses(
        &self,
        host: &str,
        addresses: Vec<IpAddr>,
        is_proxy: bool,
    ) -> Result<Vec<IpAddr>, OutboundPolicyError> {
        let all_must_be_allowed = self.proxy_dns && !is_proxy;
        let allowed: Vec<IpAddr> = if all_must_be_allowed {
            if !addresses.is_empty()
                && addresses
                    .iter()
                    .all(|address| self.address_allowed(host, *address))
            {
                addresses.clone()
            } else {
                Vec::new()
            }
        } else {
            addresses
                .iter()
                .copied()
                .filter(|address| {
                    if is_proxy {
                        !web_fetch_metadata_address(*address)
                    } else {
                        self.address_allowed(host, *address)
                    }
                })
                .collect()
        };
        if allowed.is_empty() {
            return Err(OutboundPolicyError {
                host: host.to_owned(),
                blocked: addresses,
            });
        }
        Ok(allowed)
    }
}

impl reqwest::dns::Resolve for WebFetchResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let resolver = self.clone();
        Box::pin(async move {
            let addresses = resolver.resolve_allowed(name.as_str()).await?;
            Ok(Box::new(
                addresses
                    .into_iter()
                    .map(|address| SocketAddr::new(address, 0)),
            ) as reqwest::dns::Addrs)
        })
    }
}

fn push_proxy_host(hosts: &mut Vec<String>, proxy: &str) {
    if let Some(host) = reqwest::Url::parse(proxy)
        .ok()
        .and_then(|url| url.host_str().map(normalize_web_fetch_host))
        && !hosts.contains(&host)
    {
        hosts.push(host);
    }
}

fn normalize_web_fetch_host(host: &str) -> String {
    bare_host(host.trim())
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn web_fetch_address_allowed(security: &SecurityPolicy, address: IpAddr) -> bool {
    web_fetch_address_allowed_for_host(security, "", address)
}

fn web_fetch_address_allowed_for_host(
    security: &SecurityPolicy,
    host: &str,
    address: IpAddr,
) -> bool {
    if web_fetch_address_is_dangerous(address) {
        return false;
    }
    security.allow_private_endpoints
        || public_address(address)
        || security.outbound_allowlist.iter().any(|entry| {
            entry.matches_ip(address) || (!host.is_empty() && entry.matches_host(host))
        })
}

fn web_search_address_allowed_for_host(
    security: &SecurityPolicy,
    host: &str,
    address: IpAddr,
) -> bool {
    if web_address_is_dangerous(address, true) {
        return false;
    }
    security.allow_private_endpoints
        || public_address(address)
        || security.outbound_allowlist.iter().any(|entry| {
            entry.matches_ip(address) || (!host.is_empty() && entry.matches_host(host))
        })
}

/// The ranges no `web_fetch` deployment may reach, including IPv4-mapped IPv6.
fn web_fetch_address_is_dangerous(address: IpAddr) -> bool {
    web_address_is_dangerous(address, false)
}

fn web_address_is_dangerous(address: IpAddr, allow_loopback: bool) -> bool {
    if web_fetch_metadata_address(address) {
        return true;
    }
    let address = match address {
        IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map_or(IpAddr::V6(address), IpAddr::V4),
        address => address,
    };
    match address {
        IpAddr::V4(address) => {
            (address.is_loopback() && !allow_loopback)
                || address.octets()[0] == 0
                || address.is_link_local()
                || address.is_multicast()
                || address.is_broadcast()
        }
        IpAddr::V6(address) => {
            let segments = address.segments();
            (address.is_loopback() && !allow_loopback)
                || address.is_unspecified()
                // Deprecated IPv4-compatible addresses must not provide a
                // second spelling for a forbidden IPv4 destination.
                || (!address.is_loopback()
                    && segments[..6].iter().all(|segment| *segment == 0))
                // RFC 2765's translated-address prefix is another spelling
                // for the IPv4 destinations barred above.
                || segments[..6] == [0, 0, 0, 0, 0xffff, 0]
                || address.is_unicast_link_local()
                || address.is_multicast()
        }
    }
}

/// Cloud metadata and platform endpoints that stay forbidden even when Local
/// mode admits private networks or an Operator allowlists every address.
///
/// Alibaba Cloud, Oracle Cloud, Azure's platform wire server, and the AWS
/// IPv6 metadata endpoint do not all live in link-local space, so the generic
/// dangerous-range checks cannot protect them on their own. IPv4-mapped IPv6
/// spellings are normalized before comparison.
fn web_fetch_metadata_address(address: IpAddr) -> bool {
    let address = match address {
        IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map_or(IpAddr::V6(address), IpAddr::V4),
        address => address,
    };
    match address {
        IpAddr::V4(address) => matches!(
            address.octets(),
            [100, 100, 100, 200]
                | [192, 0, 0, 192]
                | [168, 63, 129, 16]
                | [169, 254, 169, 254]
                | [169, 254, 170, 2]
        ),
        IpAddr::V6(address) => address == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x254),
    }
}

pub use neha::config::url_is_loopback;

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

/// Whether an address is a globally routable public unicast address.
///
/// Every non-global and special-purpose range is refused: loopback, private,
/// link-local, carrier-grade NAT, documentation, benchmarking, multicast,
/// broadcast, unspecified, and the IPv6 special ranges (site-local, Teredo,
/// 6to4, NAT64, discard-only, ORCHID, and the IETF protocol-assignment block).
/// IPv4-mapped IPv6 addresses are judged by the IPv4 address they carry.
///
/// This is the one public-address rule shared by the outbound DNS policy and
/// the OAuth client-metadata origin check.
#[must_use]
pub fn public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => public_ipv4(address),
        IpAddr::V6(address) => {
            if let Some(address) = address.to_ipv4_mapped() {
                return public_ipv4(address);
            }
            // Start from global unicast (2000::/3), then remove the special
            // ranges inside it. Site-local fec0::/10, NAT64 64:ff9b::/96,
            // discard-only 100::/64, and the IPv6 multicast, unique-local, and
            // link-local ranges are outside global unicast and already refused.
            let segments = address.segments();
            if segments[0] & 0xe000 != 0x2000 {
                return false;
            }
            !((segments[0] == 0x2001 && segments[1] <= 0x01ff)
                || (segments[0] == 0x2001 && segments[1] == 0x0db8)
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
    let protocol = (octets[0] == 192 && octets[1] == 0 && matches!(octets[2], 0 | 2))
        || (octets[0] == 192 && octets[1] == 31 && octets[2] == 196)
        || (octets[0] == 192 && octets[1] == 52 && octets[2] == 193);
    let benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
    let documentation = (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113);
    let relay = octets[0] == 192 && octets[1] == 88 && octets[2] == 99;
    let as112 = octets[0] == 192 && octets[1] == 175 && octets[2] == 48;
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
        || as112
        || octets[0] >= 224)
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;
    use std::sync::Arc;

    use super::{
        OutboundAllowEntry, OutboundPolicyError, SecurityPolicy, WebFetchResolver,
        apply_web_fetch_policy, apply_web_search_policy, destination_is_allowed,
        endpoint_is_allowed, find_policy_error, permitted_address,
        permitted_address_with_allowlist, public_address, resolve_outbound_tcp, url_is_loopback,
        web_fetch_address_allowed_for_host, web_fetch_host_allowed,
    };

    #[test]
    fn web_fetch_always_refuses_loopback_and_metadata_destinations() {
        for security in [
            SecurityPolicy::default(),
            SecurityPolicy {
                allow_private_endpoints: false,
                ..SecurityPolicy::default()
            },
            SecurityPolicy {
                allow_private_endpoints: false,
                outbound_allowlist: Arc::from(vec![
                    OutboundAllowEntry::parse("0.0.0.0/0").unwrap(),
                    OutboundAllowEntry::parse("::/0").unwrap(),
                ]),
                ..SecurityPolicy::default()
            },
            SecurityPolicy {
                outbound_proxy: Some(Arc::from("http://proxy.example:3128")),
                ..SecurityPolicy::default()
            },
        ] {
            for host in [
                "127.0.0.1",
                "127.10.20.30",
                "[::1]",
                "localhost",
                "LOCALHOST.",
                "service.localhost",
                "0.0.0.0",
                "0.0.0.1",
                "0.1.2.3",
                "[::]",
                "100.100.100.200",
                "192.0.0.192",
                "168.63.129.16",
                "169.254.169.254",
                "169.254.170.2",
                "[fd00:ec2::254]",
                "[::ffff:100.100.100.200]",
                "[::ffff:192.0.0.192]",
                "[::ffff:168.63.129.16]",
                "[::ffff:169.254.169.254]",
                "[::ffff:169.254.170.2]",
                "[fe80::1]",
                "[::ffff:127.0.0.1]",
                "[::ffff:0.0.0.0]",
                "[::ffff:0.0.0.1]",
                "[::ffff:0:a00:1]",
                "[::ffff:0:7f00:1]",
            ] {
                assert!(
                    !web_fetch_host_allowed(&security, host),
                    "{host} must be refused under {security:?}"
                );
            }
        }
    }

    #[test]
    fn web_fetch_keeps_local_private_and_fake_ip_access_but_strict_mode_does_not() {
        let local = SecurityPolicy::default();
        let strict = SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        };
        for host in [
            "198.18.0.5",
            "10.0.0.5",
            "172.16.0.5",
            "192.168.1.10",
            "[2001:2::1]",
        ] {
            assert!(web_fetch_host_allowed(&local, host), "{host}");
            assert!(!web_fetch_host_allowed(&strict, host), "{host}");
        }
        assert!(web_fetch_host_allowed(&local, "service.example.com"));
        assert!(web_fetch_host_allowed(&strict, "service.example.com"));

        let allowlisted = SecurityPolicy {
            outbound_allowlist: Arc::from(vec![
                OutboundAllowEntry::parse("198.18.0.0/15").unwrap(),
                OutboundAllowEntry::parse("service.internal").unwrap(),
            ]),
            ..strict
        };
        assert!(web_fetch_host_allowed(&allowlisted, "198.18.0.1"));
        assert!(web_fetch_address_allowed_for_host(
            &allowlisted,
            "service.internal",
            "192.168.1.10".parse().unwrap()
        ));
        assert!(!web_fetch_address_allowed_for_host(
            &allowlisted,
            "service.internal",
            "169.254.169.254".parse().unwrap()
        ));
    }

    #[tokio::test]
    async fn web_fetch_resolver_never_returns_a_dangerous_literal() {
        for security in [
            SecurityPolicy::default(),
            SecurityPolicy {
                allow_private_endpoints: false,
                ..SecurityPolicy::default()
            },
        ] {
            let resolver = WebFetchResolver::new(security);
            for host in [
                "127.0.0.1",
                "[::1]",
                "169.254.169.254",
                "[::ffff:127.0.0.1]",
            ] {
                assert!(resolver.resolve_allowed(host).await.is_err(), "{host}");
            }
        }
        let local = WebFetchResolver::new(SecurityPolicy::default());
        assert_eq!(
            local.resolve_allowed("198.18.0.1").await.unwrap(),
            vec!["198.18.0.1".parse::<IpAddr>().unwrap()]
        );
        let strict = WebFetchResolver::new(SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        });
        assert!(strict.resolve_allowed("198.18.0.1").await.is_err());
        let proxy = WebFetchResolver::with_proxy_hosts(
            SecurityPolicy {
                allow_private_endpoints: false,
                ..SecurityPolicy::default()
            },
            vec!["127.0.0.1".to_owned()],
        );
        assert!(proxy.resolve_allowed("127.0.0.1").await.is_ok());
        let metadata_proxy = WebFetchResolver::with_proxy_hosts(
            SecurityPolicy::default(),
            vec!["100.100.100.200".to_owned()],
        );
        assert!(
            metadata_proxy
                .resolve_allowed("100.100.100.200")
                .await
                .is_err()
        );
    }

    #[test]
    fn proxy_preflight_rejects_mixed_dns_while_direct_keeps_public_answers() {
        let public: IpAddr = "93.184.216.34".parse().unwrap();
        let metadata: IpAddr = "169.254.169.254".parse().unwrap();
        let addresses = vec![public, metadata];
        let proxy = WebFetchResolver::new(SecurityPolicy {
            outbound_proxy: Some(Arc::from("http://proxy.example:3128")),
            ..SecurityPolicy::default()
        });
        let error = proxy
            .filter_resolved_addresses("mixed.example", addresses.clone(), false)
            .expect_err("a proxy must not dial a mixed public/metadata answer");
        assert_eq!(error.blocked, addresses);

        let direct = WebFetchResolver::new(SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        });
        assert_eq!(
            direct
                .filter_resolved_addresses("mixed.example", addresses, false)
                .unwrap(),
            vec![public]
        );
    }

    #[tokio::test]
    async fn web_fetch_client_does_not_follow_redirects() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buffer = [0_u8; 4096];
                let _ = socket.read(&mut buffer).await.unwrap();
                let count = seen.fetch_add(1, Ordering::SeqCst);
                let response = if count == 0 {
                    "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let client = apply_web_fetch_policy(
            reqwest::Client::builder(),
            &SecurityPolicy {
                allow_private_endpoints: false,
                ..SecurityPolicy::default()
            },
        )
        .unwrap()
        // The test maps a public-looking name to its fixture only after the
        // production policy has been applied; no test hatch reaches the crate.
        .resolve("fetch-policy.test", address)
        .build()
        .unwrap();

        let response = client
            .get(format!("http://fetch-policy.test:{}/start", address.port()))
            .send()
            .await
            .unwrap();

        assert_eq!(response.status(), reqwest::StatusCode::FOUND);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn standalone_search_admits_local_loopback_but_never_metadata() {
        let local = SecurityPolicy::default();
        let resolver = WebFetchResolver::for_search(local.clone());
        assert_eq!(
            resolver.resolve_allowed("127.0.0.1").await.unwrap(),
            vec!["127.0.0.1".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(
            resolver.resolve_allowed("[::1]").await.unwrap(),
            vec!["::1".parse::<IpAddr>().unwrap()]
        );
        assert!(resolver.resolve_allowed("localhost").await.is_ok());
        assert!(resolver.resolve_allowed("198.18.0.1").await.is_ok());

        let strict = SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        };
        let strict_resolver = WebFetchResolver::for_search(strict.clone());
        assert!(strict_resolver.resolve_allowed("127.0.0.1").await.is_err());
        assert!(strict_resolver.resolve_allowed("198.18.0.1").await.is_err());

        let allowlisted = WebFetchResolver::for_search(SecurityPolicy {
            outbound_allowlist: Arc::from(vec![
                OutboundAllowEntry::parse("127.0.0.1/32").unwrap(),
                OutboundAllowEntry::parse("198.18.0.0/15").unwrap(),
            ]),
            ..strict.clone()
        });
        assert!(allowlisted.resolve_allowed("127.0.0.1").await.is_ok());
        assert!(allowlisted.resolve_allowed("198.18.0.1").await.is_ok());

        for security in [
            local,
            SecurityPolicy {
                outbound_allowlist: Arc::from(vec![
                    OutboundAllowEntry::parse("0.0.0.0/0").unwrap(),
                    OutboundAllowEntry::parse("::/0").unwrap(),
                ]),
                ..strict
            },
        ] {
            let resolver = WebFetchResolver::for_search(security);
            for host in [
                "169.254.169.254",
                "100.100.100.200",
                "[fd00:ec2::254]",
                "[::ffff:169.254.169.254]",
            ] {
                assert!(resolver.resolve_allowed(host).await.is_err(), "{host}");
            }
        }
    }

    #[tokio::test]
    async fn standalone_search_client_does_not_follow_redirects() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0_u8; 4096];
            let _ = socket.read(&mut buffer).await.unwrap();
            seen.fetch_add(1, Ordering::SeqCst);
            socket
                .write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let client = apply_web_search_policy(
            reqwest::Client::builder(),
            &SecurityPolicy {
                allow_private_endpoints: false,
                ..SecurityPolicy::default()
            },
        )
        .unwrap()
        .resolve("search-policy.test", address)
        .build()
        .unwrap();
        let response = client
            .get(format!(
                "http://search-policy.test:{}/search",
                address.port()
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FOUND);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[test]
    fn a_loopback_url_accepts_localhost_and_loopback_literals() {
        for url in [
            "http://localhost/",
            "http://LOCALHOST:8080/mcp",
            "http://127.0.0.1:3000/mcp",
            "http://127.10.0.1/",
            "http://[::1]:8080/mcp",
        ] {
            assert!(url_is_loopback(&reqwest::Url::parse(url).unwrap()), "{url}");
        }
        for url in [
            "https://example.com/",
            "http://10.0.0.1/",
            "http://[::ffff:127.0.0.1]/",
            "http://localhost.example.com/",
        ] {
            assert!(
                !url_is_loopback(&reqwest::Url::parse(url).unwrap()),
                "{url}"
            );
        }
    }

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
            "192.31.196.1",
            "192.52.193.1",
            "192.175.48.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "192.88.99.1",
            "0.0.0.0",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fec0::1",
            "ff02::1",
            "ff05::1",
            "100::1",
            "2001:db8::1",
            "2001::1",
            "2001:2::1",
            "2001:3::1",
            "2001:4:112::1",
            "2001:10::1",
            "2001:20::1",
            "2001:30::1",
            "2002::1",
            "3fff::1",
            "64:ff9b::1",
            "64:ff9b:1::1",
            "5f00::1",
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
            "93.184.216.34",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "2a00:1450:4001:80b::200e",
            "::ffff:8.8.8.8",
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
