//! Canonical HTTP authorities and the comparisons Host and Origin use.
//!
//! These helpers are pure string work over an origin or authority. They live
//! outside the Space runtime so the Control Plane can apply the same Host and
//! Origin rules without naming the runtime that serves a Space.

use std::net::IpAddr;

/// Returns the host and non-default port of an authority, lowercased.
#[doc(hidden)]
pub fn canonical_authority(value: &str, scheme: &str) -> Option<String> {
    let (host, port) = split_authority(value)?;
    let default = if scheme == "https" { 443 } else { 80 };
    let port = match port {
        None => None,
        Some(port) => {
            let port = port.parse::<u16>().ok().filter(|port| *port != 0)?;
            (port != default).then_some(port)
        }
    };
    let host = host.to_ascii_lowercase();
    let host = if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host
    };
    Some(match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

/// Splits an authority into its host and optional port without validating
/// either; an IPv6 host is returned without its brackets.
#[doc(hidden)]
pub fn split_authority(value: &str) -> Option<(&str, Option<&str>)> {
    if let Some(rest) = value.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let port = if tail.is_empty() {
            None
        } else {
            Some(tail.strip_prefix(':')?)
        };
        return Some((host, port));
    }
    match value.split_once(':') {
        Some((host, port)) if !port.contains(':') => Some((host, Some(port))),
        Some(_) => None,
        None => Some((value, None)),
    }
}

/// Returns whether an authority names a loopback listener.
///
/// Only a bare loopback alias (`localhost`, `127.0.0.0/8`, or `::1`) with an
/// absent or valid non-zero port qualifies: a dedicated Space browser host
/// such as `neha-<hash>.localhost` is not a loopback alias.
#[doc(hidden)]
pub fn loopback_host(value: &str) -> bool {
    let Some((host, port)) = split_authority(value) else {
        return false;
    };
    if let Some(port) = port
        && !port.parse::<u16>().is_ok_and(|port| port != 0)
    {
        return false;
    }

    host == "localhost"
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

#[doc(hidden)]
pub fn same_authority(origin: &str, host: &str, scheme: &str) -> bool {
    let Some((origin_scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    // A local Space serves plain HTTP; a trusted TLS proxy presents https.
    // Accepting the other scheme would either claim transport security the
    // listener does not provide or break a real https page.
    if origin_scheme != scheme {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or(rest);
    canonical_authority(authority, scheme)
        .zip(canonical_authority(host, scheme))
        .is_some_and(|(origin, host)| origin == host)
}

/// Returns whether two authorities name the same host, ignoring the port.
///
/// A deployment's dispatcher already bounds which Hosts reach its root
/// router; this comparison lets a development origin that names a port accept
/// the same host spelled without one, as the control plane's Session cookie is
/// host-scoped rather than port-scoped.
#[doc(hidden)]
pub fn same_host_name(origin: &str, host: &str) -> bool {
    let Some((origin_name, _)) = origin
        .split_once("://")
        .map(|(_, rest)| rest)
        .and_then(|rest| {
            let authority = rest.split('/').next().unwrap_or(rest);
            split_authority(authority)
        })
    else {
        return false;
    };
    split_authority(host).is_some_and(|(host_name, _)| host_name.eq_ignore_ascii_case(origin_name))
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::{canonical_authority, loopback_host};

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 128,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_006e),
            ..ProptestConfig::default()
        }
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn canonical_authority_strips_only_default_port_and_lowercases(
            label in "[a-zA-Z]{2,10}",
            tld in "[a-zA-Z]{2,5}",
            port in 1_u16..=65_535,
        ) {
            let host = format!("{label}.{tld}");
            let lower = host.to_ascii_lowercase();
            let h443 = format!("{host}:443");
            let h80 = format!("{host}:80");
            let hport = format!("{host}:{port}");
            let h0 = format!("{host}:0");
            let expected_80 = format!("{lower}:80");
            let expected_443 = format!("{lower}:443");
            let expected_port = format!("{lower}:{port}");

            // Default ports strip only for their matching scheme; cross-scheme ports stay explicit.
            prop_assert_eq!(canonical_authority(&h443, "https"), Some(lower.clone()));
            prop_assert_eq!(canonical_authority(&h80, "http"), Some(lower));
            prop_assert_eq!(canonical_authority(&h80, "https"), Some(expected_80));
            prop_assert_eq!(canonical_authority(&h443, "http"), Some(expected_443));
            if port != 443 {
                prop_assert_eq!(canonical_authority(&hport, "https"), Some(expected_port));
            }
            prop_assert_eq!(canonical_authority(&h0, "https"), None);
        }

        #[test]
        fn loopback_host_accepts_bare_loopback_aliases_and_refuses_other_authorities(
            a in 0_u8..=255,
            b in 0_u8..=255,
            c in 0_u8..=255,
            port in prop::option::of(1_u16..=65_535),
            foreign_label in "[a-z]{2,10}",
        ) {
            let port_part = port.map(|value| format!(":{value}")).unwrap_or_default();
            for alias in [
                format!("127.{a}.{b}.{c}{port_part}"),
                format!("[::1]{port_part}"),
                format!("localhost{port_part}"),
            ] {
                prop_assert!(loopback_host(&alias), "expected loopback alias: {:?}", alias);
            }

            // Port 0 is never a valid authority port.
            prop_assert!(!loopback_host("127.0.0.1:0"));
            prop_assert!(!loopback_host("localhost:0"));

            // A dedicated per-Space `neha-<hash>.localhost` host is not a bare loopback alias.
            let dedicated = format!("neha-0123456789abcdef.localhost{port_part}");
            prop_assert!(!loopback_host(&dedicated));

            // Arbitrary non-loopback domains never pass `loopback_host`.
            let foreign = format!("{foreign_label}.example.com{port_part}");
            prop_assert!(!loopback_host(&foreign));
        }
    }
}
