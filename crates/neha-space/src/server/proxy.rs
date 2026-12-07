//! Proxy and authority rules: public origins, browser Hosts, loopback
//! listeners, and forwarding markers.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use axum::http::HeaderMap;
use axum::http::header::HOST;
use sha2::{Digest, Sha256};

use super::{ApiError, ServerError, SpaceServer};

pub(super) fn same_authority(origin: &str, host: &str, scheme: &str) -> bool {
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

/// Returns the host and non-default port of an authority, lowercased.
pub(crate) fn canonical_authority(value: &str, scheme: &str) -> Option<String> {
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

/// Returns whether `host` is the authority the browser uses for this Space.
pub(super) fn is_browser_authority(server: &SpaceServer, host: &str) -> bool {
    let scheme = server.browser_scheme();
    match server.browser_authority() {
        Some(expected) => canonical_authority(&expected, scheme)
            .zip(canonical_authority(host, scheme))
            .is_some_and(|(expected, host)| expected == host),
        None => split_authority(host)
            .is_some_and(|(name, _)| name.eq_ignore_ascii_case(&server.browser_host)),
    }
}

pub(super) fn public_url_from_env() -> Result<Option<String>, ServerError> {
    let Some(value) = std::env::var_os("NEHA_PUBLIC_URL") else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .ok_or_else(|| ServerError::PublicUrl("the public URL is not UTF-8".to_owned()))?;
    normalize_public_url(Some(value.to_owned()))
}

/// Validates a public HTTPS origin and returns its canonical form.
///
/// `--domain` builds `https://<domain>`; `NEHA_PUBLIC_URL` supplies a full
/// origin. Both end here, so the Space stores one canonical origin.
pub(super) fn normalize_public_url(
    public_url: Option<String>,
) -> Result<Option<String>, ServerError> {
    let Some(value) = public_url else {
        return Ok(None);
    };
    let url = reqwest::Url::parse(&value)
        .map_err(|error| ServerError::PublicUrl(format!("{value}: {error}")))?;
    if url.scheme() != "https" {
        return Err(ServerError::PublicUrl(
            "the public URL must use https".to_owned(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ServerError::PublicUrl(
            "the public URL must not carry credentials".to_owned(),
        ));
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(ServerError::PublicUrl(
            "the public URL must be an origin with no path, query, or fragment".to_owned(),
        ));
    }
    Ok(Some(url.origin().ascii_serialization()))
}

pub(crate) fn loopback_host(value: &str) -> bool {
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

/// Refuses a listener beyond this machine without a public origin.
///
/// A TLS proxy terminates the public connection and forwards to a Space that
/// listens on a private address. Without a configured public origin there is
/// no such proxy, so serving the private address would offer the Space in
/// plaintext to everything that can reach it.
pub(super) fn refuse_unencrypted_listener(
    addr: SocketAddr,
    public_url: Option<&str>,
) -> Result<(), ServerError> {
    if addr.ip().is_loopback() || public_url.is_some() {
        return Ok(());
    }

    Err(ServerError::UnencryptedListener(format!(
        "a Space that listens beyond this machine needs a TLS proxy: pass --domain or set \
         NEHA_PUBLIC_URL, or keep NEHA_BIND on loopback (it names {addr})"
    )))
}

pub(super) fn split_authority(value: &str) -> Option<(&str, Option<&str>)> {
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

pub(super) fn path_identity(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect()
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.to_string_lossy().into_owned().into_bytes()
    }
}

/// Returns the stable browser hostname for a Space.
///
/// A cookie is scoped to a host but not a port. A dedicated `*.localhost`
/// hostname keeps the browser session off shared loopback aliases and other
/// local services.
pub(crate) fn browser_host(home: &Path) -> String {
    let digest = Sha256::digest(path_identity(home));
    let suffix: String = digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("neha-{suffix}.localhost")
}

/// Returns the canonical origin a Computer says it reaches, or `None` when
/// the value is not an origin with no credentials or path.
pub(super) fn computer_origin(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return None;
    }

    Some(url.origin().ascii_serialization())
}

/// Refuses a local-ticket route reached through a proxy.
///
/// The ticket is the Space machine's own shorthand for pairing a Computer
/// with no code. On a public origin it must not become another unauthenticated
/// entry: a direct loopback peer must also name a local authority and carry no
/// forwarding marker. A same-host proxy that preserves the public Host is
/// refused even when it forgets to add a forwarded header.
pub(super) fn local_ticket_only(
    server: &SpaceServer,
    peer: SocketAddr,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if server.proxy.deployment().is_cluster() {
        return Err(ApiError::forbidden(
            "the local Computer ticket is unavailable in a Cluster deployment",
        ));
    }
    let host = headers.get(HOST).and_then(|value| value.to_str().ok());
    let local_authority = host.is_some_and(|host| {
        loopback_host(host)
            || ((server.public_url.is_none() || server.browser_scheme() == "http")
                && is_browser_authority(server, host))
    });
    let direct = peer.ip().is_loopback() && local_authority && !has_forwarding_marker(headers);
    if direct {
        return Ok(());
    }

    Err(ApiError::forbidden(
        "the local Computer ticket is available only on the Space's machine",
    ))
}

/// Returns whether a request carries a header a proxy adds.
fn has_forwarding_marker(headers: &HeaderMap) -> bool {
    [
        "forwarded",
        "via",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-real-ip",
    ]
    .iter()
    .any(|name| headers.contains_key(*name))
}
