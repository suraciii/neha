//! Proxy and authority rules: public origins, browser Hosts, loopback
//! listeners, and forwarding markers.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use axum::http::HeaderMap;
use axum::http::header::HOST;
use sha2::{Digest, Sha256};

use crate::authority::{canonical_authority, split_authority};

use super::{ApiError, ServerError, SpaceServer};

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
#[doc(hidden)]
pub fn normalize_public_url(public_url: Option<String>) -> Result<Option<String>, ServerError> {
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
#[doc(hidden)]
pub fn browser_host(home: &Path) -> String {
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
    // The request's resolved origin says whether it names this machine: a
    // loopback alias or the Local browser origin does, an external HTTPS
    // origin never does even when a same-host proxy preserves it. A Hosted
    // deployment keeps its old rule (an HTTP public origin counts as local).
    let local_authority = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|host| super::resolve(server, host))
        .is_some_and(|resolved| match resolved.kind {
            super::OriginKind::LocalLoopback | super::OriginKind::LocalAlias => true,
            super::OriginKind::HostedPublic => resolved.scheme == "http",
            super::OriginKind::ExternalHttps => false,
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

#[cfg(test)]
mod origin_proptests {
    use std::path::Path;

    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use crate::authority::same_authority;

    use super::{browser_host, loopback_host, normalize_public_url};

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 128,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_006d),
            ..ProptestConfig::default()
        }
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn loopback_aliases_are_never_confused_with_browser_host_or_foreign_hosts(
            a in 0_u8..=255,
            b in 0_u8..=255,
            c in 0_u8..=255,
            port in prop::option::of(1_u16..=65_535),
            home_suffix in "[a-z0-9/_-]{1,24}",
            foreign_label in "[a-z]{2,10}",
        ) {
            let port_part = port.map(|p| format!(":{p}")).unwrap_or_default();
            for alias in [
                format!("127.{a}.{b}.{c}{port_part}"),
                format!("[::1]{port_part}"),
                format!("localhost{port_part}"),
            ] {
                prop_assert!(loopback_host(&alias), "expected loopback alias: {:?}", alias);
            }

            // Port 0 is never a valid loopback authority.
            prop_assert!(!loopback_host("127.0.0.1:0"));
            prop_assert!(!loopback_host("localhost:0"));

            // Dedicated per-Space `neha-<hash>.localhost` host is never a bare loopback alias,
            // guaranteeing bare loopback cookies/hosts can never collide with a Space's browser origin.
            let dedicated = browser_host(Path::new(&format!("/tmp/{home_suffix}")));
            prop_assert!(dedicated.starts_with("neha-"));
            prop_assert!(dedicated.ends_with(".localhost"));
            prop_assert!(!loopback_host(&dedicated));
            let dedicated_with_port = format!("{dedicated}{port_part}");
            prop_assert!(!loopback_host(&dedicated_with_port));

            // Arbitrary non-loopback domains never pass `loopback_host`.
            let foreign = format!("{foreign_label}.example.com{port_part}");
            prop_assert!(!loopback_host(&foreign));
        }

        #[test]
        fn normalize_public_url_accepts_only_clean_https_origins(
            host in "[a-z]{2,10}\\.[a-z]{2,6}",
            port in prop::option::of(1_u16..=65_535),
            extra in "[a-z0-9]{1,8}",
        ) {
            let port_part = port.map(|p| format!(":{p}")).unwrap_or_default();
            let valid = format!("https://{host}{port_part}");
            let normalized = normalize_public_url(Some(valid.clone())).unwrap().unwrap();
            prop_assert!(normalized.starts_with("https://"));
            let host_with_port = format!("{host}{port_part}");
            prop_assert!(same_authority(&normalized, &host_with_port, "https"));
            prop_assert!(!same_authority(&normalized, &host_with_port, "http"));

            // Non-HTTPS, credentials, paths, queries, and fragments are always refused.
            for bad in [
                format!("http://{host}{port_part}"),
                format!("https://{extra}@{host}{port_part}"),
                format!("https://{host}{port_part}/{extra}"),
                format!("https://{host}{port_part}?{extra}=1"),
                format!("https://{host}{port_part}#{extra}"),
            ] {
                prop_assert!(
                    normalize_public_url(Some(bad.clone())).is_err(),
                    "accepted invalid public URL: {:?}",
                    bad
                );
            }
        }
    }
}
