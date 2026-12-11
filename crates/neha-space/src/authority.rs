//! Canonical HTTP authorities and the comparisons Host and Origin use.
//!
//! These helpers are pure string work over an origin or authority. They live
//! outside the Space runtime so the Control Plane can apply the same Host and
//! Origin rules without naming the runtime that serves a Space.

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
