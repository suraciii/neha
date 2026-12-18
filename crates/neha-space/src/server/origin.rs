//! The single authority for which browser origin one request addresses.
//!
//! A Local Space may answer on two origins at once: its stable loopback
//! `.localhost` origin (plain HTTP) and one external HTTPS origin reached
//! through a TLS proxy the user runs. Cookies, Host and Origin checks, CSP,
//! HSTS, Passkey RP IDs, and the Local Computer ticket all follow the origin
//! this module resolves for the request, so no caller has to reconstruct the
//! rule from `Host` headers or the deployment's public URL.

use super::{SpaceServer, is_browser_authority, loopback_host, same_authority};

/// Which browser origin a request addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OriginKind {
    /// The Space's stable `http://neha-<hash>.localhost:<port>` origin.
    LocalLoopback,
    /// A bare loopback alias (`127.0.0.1`, `localhost`) that pages redirect
    /// away from. API health checks and the Local Computer ticket may use it,
    /// but it owns no session cookie.
    LocalAlias,
    /// The configured external `https://<host>` origin of a Local Space.
    ExternalHttps,
    /// The public origin a Hosted Space serves (Standalone or Cluster).
    HostedPublic,
    /// The dedicated cookie-less origin public Page snapshots are served from.
    PublicPages,
}

/// One request's resolved origin and the policy it implies.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedOrigin {
    /// Which origin shape this request addresses.
    pub kind: OriginKind,
    /// The canonical origin, with no trailing slash.
    pub origin: String,
    /// The URL scheme of that origin: `http` or `https`.
    pub scheme: &'static str,
    /// Whether the session cookie carries the `Secure` attribute.
    pub secure_cookie: bool,
    /// The session cookie name this origin uses.
    pub cookie_name: String,
    /// Whether responses from this origin state HSTS.
    pub emit_hsts: bool,
}

impl ResolvedOrigin {
    /// Returns whether this request addresses a browser-facing origin.
    ///
    /// A bare loopback alias is not one: pages redirect it to the stable
    /// `.localhost` origin, and no cookie is scoped to it.
    #[must_use]
    pub(crate) fn is_browser(&self) -> bool {
        !matches!(self.kind, OriginKind::LocalAlias)
    }
}

/// Resolves the origin one request's `Host` header names.
///
/// Returns `None` when the `Host` names neither this Space's browser origin,
/// its configured external origin, nor a loopback alias. Callers answer that
/// with the uniform refusal.
pub(crate) fn resolve(server: &SpaceServer, host: &str) -> Option<ResolvedOrigin> {
    let public_pages = &server.plane.config.public_pages;
    if public_pages.allow_public_page_links
        && server.proxy.deployment() != crate::config::DeploymentMode::Local
        && let Some(origin) = public_pages.origin.as_deref()
    {
        let scheme = if origin.starts_with("https://") {
            "https"
        } else {
            "http"
        };
        if same_authority(origin, host, scheme) {
            return Some(ResolvedOrigin {
                kind: OriginKind::PublicPages,
                origin: origin.trim_end_matches('/').to_owned(),
                scheme,
                secure_cookie: false,
                cookie_name: String::new(),
                emit_hsts: scheme == "https",
            });
        }
    }
    // The external origin is checked first: it is the one additional browser
    // authority a Local Space serves, and nothing else may shadow it.
    if let Some(external) = server.external_origin.as_deref()
        && same_authority(external, host, "https")
    {
        return Some(ResolvedOrigin {
            kind: OriginKind::ExternalHttps,
            origin: external.to_owned(),
            scheme: "https",
            secure_cookie: true,
            cookie_name: "__Host-neha_host".to_owned(),
            emit_hsts: true,
        });
    }
    if server.proxy.deployment() == crate::config::DeploymentMode::Local {
        if is_browser_authority(server, host) {
            // A Local Space started with a public origin through the legacy
            // single-origin entry serves that HTTPS origin as its browser
            // origin; hosting uses the external-origin field instead.
            if server.browser_scheme() == "https" {
                return Some(ResolvedOrigin {
                    kind: OriginKind::ExternalHttps,
                    origin: server
                        .public_url
                        .clone()
                        .unwrap_or_else(|| server.browser_origin()),
                    scheme: "https",
                    secure_cookie: true,
                    cookie_name: server.session_cookie.clone(),
                    emit_hsts: true,
                });
            }
            return Some(local(server));
        }
        if loopback_host(host) {
            return Some(ResolvedOrigin {
                kind: OriginKind::LocalAlias,
                ..local(server)
            });
        }
    } else if is_browser_authority(server, host) {
        let scheme = server.browser_scheme();
        return Some(ResolvedOrigin {
            kind: OriginKind::HostedPublic,
            origin: server
                .public_url
                .clone()
                .unwrap_or_else(|| server.browser_origin()),
            scheme,
            secure_cookie: scheme == "https",
            cookie_name: server.session_cookie.clone(),
            emit_hsts: scheme == "https",
        });
    } else if loopback_host(host) {
        // A Hosted Space still answers its own machine on a loopback alias:
        // health checks and the local ticket arrive there. No page is served
        // and no cookie is scoped to it.
        return Some(ResolvedOrigin {
            kind: OriginKind::LocalAlias,
            origin: server.browser_origin(),
            scheme: "http",
            secure_cookie: false,
            cookie_name: server.session_cookie.clone(),
            emit_hsts: false,
        });
    }
    None
}

/// Returns the Local browser origin policy a loopback listener serves.
pub(crate) fn local(server: &SpaceServer) -> ResolvedOrigin {
    ResolvedOrigin {
        kind: OriginKind::LocalLoopback,
        origin: server.browser_origin(),
        scheme: "http",
        secure_cookie: false,
        cookie_name: server.session_cookie.clone(),
        emit_hsts: false,
    }
}

/// Resolves `host` only when it names a browser origin this Space serves.
///
/// Cookie-bearing routes use this: a loopback alias owns no session, and a
/// foreign Host has no cookie at all.
pub(crate) fn browser_origin(server: &SpaceServer, host: &str) -> Option<ResolvedOrigin> {
    resolve(server, host).filter(ResolvedOrigin::is_browser)
}

/// Returns the origin and policy for one request's headers, when the Host
/// names this Space.
pub(crate) fn resolve_headers(
    server: &SpaceServer,
    headers: &axum::http::HeaderMap,
) -> Option<ResolvedOrigin> {
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())?;
    resolve(server, host)
}

/// Returns the origin one request addresses, or the Space's browser origin
/// when the request's Host names no origin this Space serves.
pub(crate) fn request_origin(server: &SpaceServer, headers: &axum::http::HeaderMap) -> String {
    resolve_headers(server, headers)
        .map(|origin| origin.origin)
        .unwrap_or_else(|| server.browser_origin())
}
