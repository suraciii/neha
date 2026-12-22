//! Proxy selection that honours `NO_PROXY`.
//!
//! iroh 1.7's `Builder::proxy_from_env()` checks only `HTTP_PROXY` and
//! `HTTPS_PROXY`, ignores `NO_PROXY`, and prefers `HTTP_PROXY` even for an
//! `https://` relay. Neha computes the proxy itself from [`ProxyEnv`] and only
//! passes the result to `Builder::proxy_url` when the relay host is neither
//! loopback nor excluded. A Desktop with a system proxy must still be able to
//! reach a relay on LAN, Tailscale or localhost.

use std::collections::BTreeMap;
use std::net::IpAddr;

use url::Url;

/// The proxy-related environment variables, captured once before building an
/// endpoint.
///
/// Only the six proxy variables are retained, so unrelated process secrets are
/// not copied into this structure.
#[derive(Clone, Default)]
pub struct ProxyEnv {
    vars: BTreeMap<String, String>,
}

impl ProxyEnv {
    /// Captures `HTTPS_PROXY`, `https_proxy`, `HTTP_PROXY`, `http_proxy`,
    /// `NO_PROXY` and `no_proxy` from the current process environment.
    #[must_use]
    pub fn from_system() -> Self {
        const NAMES: &[&str] = &[
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "NO_PROXY",
            "no_proxy",
        ];
        let vars = NAMES
            .iter()
            .filter_map(|name| {
                std::env::var(name)
                    .ok()
                    .map(|value| ((*name).to_string(), value))
            })
            .collect();
        Self { vars }
    }

    /// Builds an environment from explicit pairs, for callers with their own
    /// configuration source and for tests.
    #[must_use]
    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        Self {
            vars: pairs
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        }
    }

    /// Returns one variable's value.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    /// Resolves the proxy for one target host.
    #[must_use]
    pub fn proxy_for_target(&self, https: bool, host: &str, port: u16) -> Option<Url> {
        proxy_for_target(https, host, port, self)
    }
}

fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn is_loopback_host(host: &str) -> bool {
    let bare = normalize_host(host);
    if bare == "localhost" || bare.ends_with(".localhost") {
        return true;
    }
    bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn ip_in_cidr(entry: &str, target: IpAddr) -> Option<bool> {
    let (network, prefix) = entry.split_once('/')?;
    let network: IpAddr = network.trim().parse().ok()?;
    let prefix: u8 = prefix.trim().parse().ok()?;
    match (network.to_canonical(), target.to_canonical()) {
        (IpAddr::V4(network), IpAddr::V4(target)) => {
            if prefix > 32 {
                return Some(false);
            }
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - u32::from(prefix))
            };
            Some((u32::from(network) & mask) == (u32::from(target) & mask))
        }
        (IpAddr::V6(network), IpAddr::V6(target)) => {
            if prefix > 128 {
                return Some(false);
            }
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - u32::from(prefix))
            };
            Some((u128::from(network) & mask) == (u128::from(target) & mask))
        }
        _ => Some(false),
    }
}

/// Splits one `NO_PROXY` entry into its host pattern and optional port.
fn split_no_proxy_entry(entry: &str) -> (&str, Option<u16>) {
    if let Some(rest) = entry.strip_prefix('[') {
        if let Some((host, after)) = rest.split_once(']') {
            let port = after.strip_prefix(':').and_then(|port| port.parse().ok());
            return (host, port);
        }
        return (entry, None);
    }
    // A single colon means `host:port`; an IPv6 literal has more than one.
    if entry.matches(':').count() == 1
        && let Some((host, port)) = entry.split_once(':')
        && let Ok(port) = port.parse::<u16>()
    {
        return (host, Some(port));
    }
    (entry, None)
}

fn matches_no_proxy(no_proxy: &str, target_host: &str, target_port: u16) -> bool {
    let target = normalize_host(target_host);
    let target_ip = target.parse::<IpAddr>().ok().map(|ip| ip.to_canonical());
    for entry in no_proxy.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if entry == "*" {
            return true;
        }
        let (pattern, port) = split_no_proxy_entry(entry);
        if let Some(port) = port
            && port != target_port
        {
            continue;
        }
        let pattern = pattern
            .trim()
            .trim_start_matches('.')
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if pattern.is_empty() {
            continue;
        }
        if pattern.contains('/') {
            if let Some(ip) = target_ip
                && ip_in_cidr(&pattern, ip) == Some(true)
            {
                return true;
            }
            continue;
        }
        if let (Ok(pattern_ip), Some(ip)) = (pattern.parse::<IpAddr>(), target_ip) {
            if pattern_ip.to_canonical() == ip {
                return true;
            }
            continue;
        }
        if target == pattern || target.ends_with(&format!(".{pattern}")) {
            return true;
        }
    }
    false
}

/// Resolves the proxy for one target host.
///
/// Loopback targets (`localhost`, `*.localhost`, loopback IPs) and hosts that
/// match `NO_PROXY` never use a proxy. `NO_PROXY` understands `*`, exact hosts,
/// domain suffixes (with or without a leading dot), IP literals, CIDR prefixes
/// and an optional `:port`. For HTTPS targets `HTTPS_PROXY` wins over
/// `HTTP_PROXY`; plain HTTP only looks at `HTTP_PROXY`. Invalid proxy URLs are
/// ignored.
#[must_use]
pub fn proxy_for_target(https: bool, host: &str, port: u16, env: &ProxyEnv) -> Option<Url> {
    if is_loopback_host(host) {
        return None;
    }
    if let Some(no_proxy) = env.get("NO_PROXY").or_else(|| env.get("no_proxy"))
        && matches_no_proxy(no_proxy, host, port)
    {
        return None;
    }
    let names: &[&str] = if https {
        &["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"]
    } else {
        &["HTTP_PROXY", "http_proxy"]
    };
    for name in names {
        let Some(raw) = env
            .get(name)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        if let Ok(url) = Url::parse(raw)
            && matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
        {
            return Some(url);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> ProxyEnv {
        ProxyEnv::from_pairs(pairs.iter().map(|(name, value)| (*name, *value)))
    }

    #[test]
    fn loopback_is_never_proxied_and_no_proxy_wins() {
        let e = env(&[
            ("HTTPS_PROXY", "http://127.0.0.1:7890"),
            (
                "NO_PROXY",
                "localhost, .internal.example, 10.0.0.0/8, 192.168.0.0/16, fd00::/8",
            ),
        ]);
        assert!(proxy_for_target(true, "127.0.0.1", 443, &e).is_none());
        assert!(proxy_for_target(true, "localhost", 443, &e).is_none());
        assert!(proxy_for_target(true, "relay.localhost", 443, &e).is_none());
        assert!(proxy_for_target(true, "relay.internal.example", 443, &e).is_none());
        assert!(proxy_for_target(true, "internal.example", 443, &e).is_none());
        assert!(proxy_for_target(true, "relay.example.com", 443, &e).is_some());
        // CIDR entries match IP targets of the same family only.
        assert!(proxy_for_target(true, "10.1.2.3", 443, &e).is_none());
        assert!(proxy_for_target(true, "192.168.4.5", 443, &e).is_none());
        assert!(proxy_for_target(true, "11.1.2.3", 443, &e).is_some());
        assert!(proxy_for_target(true, "[fd00::1]", 443, &e).is_none());
    }

    #[test]
    fn port_qualified_entries_and_wildcard_are_honoured() {
        let e = env(&[
            ("HTTPS_PROXY", "http://proxy:3128"),
            ("NO_PROXY", "p2p.example.com:8443, [fd00::1]:9000"),
        ]);
        assert!(proxy_for_target(true, "p2p.example.com", 8443, &e).is_none());
        assert!(proxy_for_target(true, "p2p.example.com", 443, &e).is_some());
        assert!(proxy_for_target(true, "fd00::1", 9000, &e).is_none());
        assert!(proxy_for_target(true, "fd00::1", 443, &e).is_some());

        let wildcard = env(&[("HTTPS_PROXY", "http://proxy:3128"), ("NO_PROXY", "*")]);
        assert!(proxy_for_target(true, "anything.example.com", 443, &wildcard).is_none());
    }

    #[test]
    fn https_prefers_https_proxy_and_falls_back_to_http_proxy() {
        let both = env(&[
            ("HTTPS_PROXY", "http://secure-proxy:8443"),
            ("HTTP_PROXY", "http://plain-proxy:3128"),
        ]);
        assert_eq!(
            proxy_for_target(true, "p2p.example.com", 443, &both)
                .unwrap()
                .as_str(),
            "http://secure-proxy:8443/"
        );
        assert_eq!(
            proxy_for_target(false, "p2p.example.com", 80, &both)
                .unwrap()
                .as_str(),
            "http://plain-proxy:3128/"
        );
        let only_http = env(&[("HTTP_PROXY", "http://plain-proxy:3128")]);
        assert_eq!(
            proxy_for_target(true, "p2p.example.com", 443, &only_http)
                .unwrap()
                .as_str(),
            "http://plain-proxy:3128/"
        );
        let only_https = env(&[("HTTPS_PROXY", "http://secure-proxy:8443")]);
        assert!(proxy_for_target(false, "p2p.example.com", 80, &only_https).is_none());
        // Lowercase variable names are accepted when the uppercase name is absent.
        let lowercase = env(&[("https_proxy", "http://lower-proxy:8080")]);
        assert_eq!(
            lowercase
                .proxy_for_target(true, "p2p.example.com", 443)
                .unwrap()
                .as_str(),
            "http://lower-proxy:8080/"
        );
    }

    #[test]
    fn invalid_or_unsupported_proxy_values_are_ignored() {
        let bad = env(&[
            ("HTTPS_PROXY", "not a url"),
            ("HTTP_PROXY", "socks5://proxy:1080"),
        ]);
        assert!(proxy_for_target(true, "p2p.example.com", 443, &bad).is_none());
        let empty = env(&[("HTTPS_PROXY", "  ")]);
        assert!(proxy_for_target(true, "p2p.example.com", 443, &empty).is_none());
    }
}
