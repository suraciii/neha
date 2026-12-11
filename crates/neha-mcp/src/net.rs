//! The outbound address policy for Space-configured HTTP endpoints.
//!
//! DNS answers are filtered before reqwest connects, so a name cannot resolve
//! to a private network or a cloud metadata address. Explicit loopback
//! destinations remain available for local development and tests.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Resolves only public addresses, plus loopback when the destination itself
/// is an explicit loopback literal or `localhost`.
pub struct EgressResolver {
    /// Whether an explicit loopback destination is allowed. A multi-Space
    /// deployment keeps this false: one tenant must not reach the host's
    /// loopback services.
    pub allow_loopback: bool,
}

impl reqwest::dns::Resolve for EgressResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        let allow_loopback = self.allow_loopback;
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|error| -> BoxError { Box::new(error) })?;
            let allowed: Vec<SocketAddr> = addresses
                .filter(|address| permitted_address(&host, address.ip(), allow_loopback))
                .collect();
            if allowed.is_empty() {
                return Err(Box::new(std::io::Error::other(
                    "the outbound endpoint has no public address",
                )) as BoxError);
            }
            Ok(Box::new(allowed.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Checks the part of a destination that can be checked before DNS.
///
/// reqwest connects IP literals without calling its DNS resolver, so callers
/// must refuse disallowed literals separately. Names are admitted here and
/// must still pass [`EgressResolver`].
pub fn destination_is_allowed(host: &str, allow_loopback: bool) -> bool {
    match bare_host(host).parse::<IpAddr>() {
        Ok(address) => public_address(address) || (allow_loopback && address.is_loopback()),
        Err(_) => true,
    }
}

fn permitted_address(name: &str, address: IpAddr, allow_loopback: bool) -> bool {
    public_address(address) || (allow_loopback && explicit_loopback(name) && address.is_loopback())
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecurityPolicy {
    /// Whether an Account signs in with an email address. Local deployments
    /// sign in with a username instead.
    pub require_email: bool,
    /// Whether this deployment may install and launch a local stdio MCP
    /// server. A containerized or multi-Space deployment keeps no supported
    /// local-process sandbox, so neither may.
    pub allow_stdio_mcp: bool,
    /// Whether a Provider, MCP server, or package index may name a private or
    /// loopback address. A multi-Space deployment reaches public addresses
    /// only and follows no redirect.
    pub allow_private_endpoints: bool,
}

impl Default for SecurityPolicy {
    fn default() -> Self {
        Self {
            require_email: false,
            allow_stdio_mcp: true,
            allow_private_endpoints: true,
        }
    }
}

#[cfg(test)]
mod tests {

    use super::{destination_is_allowed, permitted_address, public_address};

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
}
