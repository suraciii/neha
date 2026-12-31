//! HTTP request guards: route naming, tracing, Host/Origin checks, and
//! security headers.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Request, State};
use axum::http::header::{CACHE_CONTROL, HOST};
use axum::http::{HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::origin::{OriginKind, ResolvedOrigin};
use super::{ApiError, MatchedRoute, SpaceServer, resolve, same_authority};
use crate::error::ErrorCause;

/// Seeds the debug lock-order root for one HTTP request.
///
/// The request's handler runs in this task, so a command-plane lock it takes
/// is checked against the global order. It is compiled only in debug and test
/// builds: a release request must not pay for a stack that is compiled out.
/// `tokio::spawn` starts a new task that does not inherit the root; a spawned
/// task seeds itself.
#[cfg(any(debug_assertions, test, feature = "test-support"))]
#[doc(hidden)]
pub async fn lock_order_root(request: Request, next: Next) -> Response {
    crate::commands::command_root(next.run(request)).await
}

/// Records the matched route template on the response.
///
/// The raw path is client-controlled and can name a file; only the router's
/// template (`/api/chats/{chat}/files`) may reach a diagnostic.
pub(super) async fn matched_route(request: Request, next: Next) -> Response {
    let route = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|matched| matched.as_str().to_owned());
    let mut response = next.run(request).await;
    if let Some(route) = route {
        response.extensions_mut().insert(MatchedRoute(route));
    }
    response
}

/// The label for the request method; an unusual method gets `OTHER`, so a
/// client cannot put arbitrary text into the field.
fn method_label(method: &axum::http::Method) -> &'static str {
    match *method {
        axum::http::Method::GET => "GET",
        axum::http::Method::POST => "POST",
        axum::http::Method::PUT => "PUT",
        axum::http::Method::DELETE => "DELETE",
        axum::http::Method::PATCH => "PATCH",
        axum::http::Method::HEAD => "HEAD",
        axum::http::Method::OPTIONS => "OPTIONS",
        _ => "OTHER",
    }
}

/// Names every request, joins its W3C trace, and records its outcome.
pub(super) async fn trace_request(request: Request, next: Next) -> Response {
    use tracing::Instrument as _;

    let method = method_label(request.method());
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 64
                && value.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
                })
        })
        .map(str::to_owned)
        .unwrap_or_else(neha_telemetry::diagnostics::request_id);
    let parent = neha_telemetry::diagnostics::inbound_parent(request.headers());
    let span = tracing::info_span!(
        target: "neha::http",
        "http.request",
        request_id = %request_id,
        "http.request.method" = method,
        route = tracing::field::Empty,
        otel.kind = "server",
    );
    neha_telemetry::diagnostics::set_parent(&span, parent.clone());

    let started = Instant::now();
    let response = next.run(request).instrument(span.clone()).await;
    let status = response.status();
    let route = response
        .extensions()
        .get::<MatchedRoute>()
        .map_or("unmatched", |route| route.0.as_str());
    let cause = response
        .extensions()
        .get::<ErrorCause>()
        .map_or("internal", |cause| cause.0);
    span.record("route", route);
    let elapsed = started.elapsed();
    let duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    let instruments = crate::metrics::install();
    instruments.http_request(route, method, status.as_u16(), elapsed.as_secs_f64());
    if status.is_server_error() {
        instruments.internal_error("http");
    }
    span.in_scope(|| {
        tracing::debug!(
            target: "neha::http",
            event = "http.request",
            request_id = %request_id,
            method,
            route,
            status = status.as_u16(),
            duration_ms,
            "request finished"
        );
        if status.is_server_error() {
            tracing::error!(
                target: "neha::http",
                event = "http.failed",
                request_id = %request_id,
                status = status.as_u16(),
                error_kind = cause,
                "the request answered with a server error"
            );
        }
    });

    let mut response = response;
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response
            .headers_mut()
            .insert(HeaderName::from_static("x-request-id"), value);
    }
    let traceparent = neha_telemetry::diagnostics::response_traceparent(&span, &parent);
    if let Ok(value) = HeaderValue::from_str(&traceparent) {
        response
            .headers_mut()
            .insert(HeaderName::from_static("traceparent"), value);
    }

    response
}

pub(super) async fn guard(
    State(server): State<Arc<SpaceServer>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_owned();
    let host = request
        .headers()
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let Some(host) = host.as_deref() else {
        tracing::warn!(target: "neha::security", event = "security.reject", reason = "host", "a request named no valid Host");
        if is_public_snapshot_prefix(&path) {
            return public_not_found();
        }
        return ApiError::forbidden("the Host header must name this Space").into_response();
    };
    // The resolver is the one authority for which origins this Space serves;
    // a Host it refuses is a request for another site.
    let Some(resolved) = resolve(&server, host) else {
        tracing::warn!(target: "neha::security", event = "security.reject", reason = "host", "a request named no valid Host");
        if is_public_snapshot_prefix(&path) {
            return public_not_found();
        }
        return ApiError::forbidden("the Host header must name this Space").into_response();
    };
    // The public-pages origin serves only Page, Bot template, and temporary
    // Bot chat links; no API, session, health check, or other Space route is
    // reachable through it.
    if resolved.kind == OriginKind::PublicPages && !is_public_snapshot_path(&path) {
        return public_not_found();
    }
    // The Webhook ingress is called by other servers, not by a browser page:
    // it carries no Session cookie, authenticates its own credential (a
    // Bearer token or Standard Webhooks signatures), and answers 401 in its
    // own JSON shape. The Host check above still applies, but the browser
    // Session rules do not: applied here they would turn a bad credential
    // into a generic 403 or 401 before the handler could answer.
    let is_webhook = neha::routing::is_space_webhook_namespace(&path);
    if !is_webhook
        && let Some(response) = refuse_cross_site_browser_request(&request, host, &resolved)
    {
        return response;
    }

    // A Webhook response is per-delivery and never for a cache.
    let mut response = next.run(request).await;
    add_space_security_headers(
        &mut response,
        Some(resolved.origin.as_str()),
        resolved.emit_hsts,
        host,
    );
    if path == "/healthz" || path == "/api" || path.starts_with("/api/") || is_webhook {
        let headers = response.headers_mut();
        if !headers.contains_key("cache-control") {
            headers.insert("cache-control", HeaderValue::from_static("no-store"));
        }
    }
    response
}

/// Applies the browser Session rules to one non-Webhook request, returning
/// the refusal when the request fails them.
///
/// A request that names a browser `Origin` must name this Space's own
/// authority (or carry an explicit Bearer credential), and a malformed
/// `Authorization` header is refused before any handler reads it.
fn refuse_cross_site_browser_request(
    request: &Request,
    host: &str,
    resolved: &ResolvedOrigin,
) -> Option<Response> {
    let is_safe_method = matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    );
    let origin = match neha_net::single_origin(request.headers()) {
        Ok(origin) => origin,
        Err(_) => {
            tracing::warn!(target: "neha::security", event = "security.reject", reason = "origin", "a request carried a malformed or repeated Origin");
            return Some(
                ApiError::forbidden("a browser Origin must name this Space").into_response(),
            );
        }
    };
    let bearer = match neha_net::credentials::request_credential(request.headers()) {
        Ok(credential) => credential.is_some(),
        Err(_) => {
            return Some(
                ApiError::new(
                    axum::http::StatusCode::UNAUTHORIZED,
                    neha::error::ErrorCode::Unauthorized,
                    "the Authorization header is not valid",
                )
                .into_response(),
            );
        }
    };
    if let Some(origin) = origin {
        let same_site = same_authority(origin, host, resolved.scheme);
        // Safe GET/HEAD requests on the public-pages origin are cookie-less
        // and read-only, so another site's Origin cannot cause a cross-site
        // state change. Non-safe methods (such as POST /c/.../messages) must
        // carry a same-authority Origin.
        if resolved.kind == OriginKind::PublicPages {
            if !is_safe_method && !same_site {
                tracing::warn!(target: "neha::security", event = "security.reject", reason = "origin", "a cross-site browser Origin targeted a public POST route");
                return Some(
                    ApiError::forbidden("a browser Origin must name this Space").into_response(),
                );
            }
        } else if (!same_site || !resolved.is_browser()) && !bearer {
            tracing::warn!(target: "neha::security", event = "security.reject", reason = "origin", "a browser Origin did not name this Space");
            return Some(
                ApiError::forbidden("a browser Origin must name this Space").into_response(),
            );
        }
    }
    None
}

/// Whether one request path is exactly a public snapshot route: a Page
/// (`/p/`) or published Bot template (`/t/`) link, either SingleOrigin or
/// Space-scoped, plus the template `/download` suffix. Every other path on
/// that origin stays 404.
fn is_public_snapshot_path(path: &str) -> bool {
    neha::routing::classify_public_snapshot_path(path).is_some()
}

/// Whether `path` starts under a public snapshot route prefix.
///
/// A malformed public snapshot path answers the same opaque 404 as an unknown
/// snapshot rather than an origin error.
fn is_public_snapshot_prefix(path: &str) -> bool {
    path.starts_with("/p/") || path.starts_with("/t/") || path.starts_with("/c/")
}

/// The uniform 404 for a public snapshot path that names no serveable route.
fn public_not_found() -> Response {
    let mut response = ApiError::not_found("no such route").into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Adds the headers every Space response uses, and HSTS on a public origin.
#[doc(hidden)]
pub fn add_space_security_headers(
    response: &mut Response,
    public_url: Option<&str>,
    emit_hsts: bool,
    host: &str,
) {
    let headers = response.headers_mut();
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    // A route that answers documents of its own states the frame policy it
    // needs; the Space-wide DENY stays for everything else.
    if !headers.contains_key("x-frame-options") {
        headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    }
    // A route may bring its own policy (the Card sandbox proxy does); it is
    // the narrower one, so it wins over the Space-wide policy.
    if !headers.contains_key("content-security-policy")
        && let Ok(value) = HeaderValue::from_str(&content_security_policy(public_url, host))
    {
        headers.insert("content-security-policy", value);
    }
    if emit_hsts {
        headers.insert(
            "strict-transport-security",
            HeaderValue::from_static("max-age=31536000"),
        );
    }
}

/// Names the origin the client may load from and talk to.
fn content_security_policy(public_url: Option<&str>, host: &str) -> String {
    let (http, ws) = match public_url {
        Some(public) if public.starts_with("https://") => {
            (public.to_owned(), public.replacen("https://", "wss://", 1))
        }
        Some(public) => (public.to_owned(), public.replacen("http://", "ws://", 1)),
        None => (format!("http://{host}"), format!("ws://{host}")),
    };
    format!(
        "default-src 'self'; base-uri 'none'; object-src 'self' blob:; \
         frame-src 'self' blob:; frame-ancestors 'none'; \
         form-action 'self'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; \
         media-src 'self' blob:; \
         font-src 'self'; manifest-src 'self'; worker-src 'self'; \
         connect-src 'self' {http} {ws}"
    )
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::extract::{ConnectInfo, Request};
    use axum::http::{HeaderValue, Method, StatusCode, header};
    use tower::ServiceExt as _;

    /// Opens one Hosted Space that also serves the public Pages origin, so a
    /// single boot covers both the Space's own origin and the public one.
    async fn space_with_public_pages() -> (tempfile::TempDir, crate::OpeningSpace) {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("config.toml"),
            "[public_pages]\norigin = \"https://pages.example.com\"\nallow_public_page_links = true\n",
        )
        .unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let mut options = crate::server::SpaceOptions::from_env(home).expect("test options");
        options.public_url = Some("https://space.example.com".to_owned());
        options.proxy = neha_net::proxy::ProxyConfig::standalone_for_test();
        options.workers = crate::config::WorkerPlan::LocalOnly;
        options.database_plan = Some(crate::config::DatabasePlan::Sqlite);
        options.delegated = None;
        let opened = crate::OpeningSpace::open(options).await.unwrap();
        (directory, opened)
    }

    fn post(path: &str, host: &str, headers: &[(&'static str, &str)]) -> Request<Body> {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::HOST, host);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let mut request = builder.body(Body::empty()).unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                12345,
            ))));
        request
    }

    #[tokio::test]
    async fn the_webhook_ingress_bypasses_the_browser_rules_but_keeps_the_host_rules() {
        let (_directory, opened) = space_with_public_pages().await;
        let app = opened.server().router();
        let hook = format!("/hooks/v1/{}", neha::id::Id::new());
        let space_host = "space.example.com";

        // The caller is a server, not a page: another site's Origin, a
        // malformed Authorization header, or an unknown Bearer token all
        // reach the handler, which owns the credential answer.
        for headers in [
            &[("origin", "https://evil.example")][..],
            &[("authorization", "Basic bm90LWEtYmVhcmVy")][..],
            &[
                ("origin", "https://evil.example"),
                ("authorization", "Bearer nht_not-a-real-token"),
            ][..],
        ] {
            let response = app
                .clone()
                .oneshot(post(&hook, space_host, headers))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{headers:?}");
            assert_eq!(
                response.headers().get(header::CACHE_CONTROL),
                Some(&HeaderValue::from_static("no-store")),
                "{headers:?}"
            );
            assert_eq!(
                response.headers().get("x-content-type-options"),
                Some(&HeaderValue::from_static("nosniff")),
                "{headers:?}"
            );
            assert!(response.headers().get(header::SET_COOKIE).is_none());
        }

        // Every other route keeps the browser rules, including failing closed
        // on repeated or non-UTF-8 Origin headers.
        let cross_site = app
            .clone()
            .oneshot(post(
                "/api/me",
                space_host,
                &[("origin", "https://evil.example")],
            ))
            .await
            .unwrap();
        assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);
        let duplicate_origin = app
            .clone()
            .oneshot(post(
                "/api/me",
                space_host,
                &[
                    ("origin", "https://space.example.com"),
                    ("origin", "https://evil.example"),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(duplicate_origin.status(), StatusCode::FORBIDDEN);
        let mut non_utf8_request = post("/api/me", space_host, &[]);
        non_utf8_request.headers_mut().append(
            header::ORIGIN,
            HeaderValue::from_bytes(b"\xff\xfe").unwrap(),
        );
        let non_utf8_origin = app.clone().oneshot(non_utf8_request).await.unwrap();
        assert_eq!(non_utf8_origin.status(), StatusCode::FORBIDDEN);
        let malformed = app
            .clone()
            .oneshot(post(
                "/api/me",
                space_host,
                &[("authorization", "Basic bm90LWEtYmVhcmVy")],
            ))
            .await
            .unwrap();
        assert_eq!(malformed.status(), StatusCode::UNAUTHORIZED);

        // The public Pages origin and a foreign Host stay closed to it.
        let pages = app
            .clone()
            .oneshot(post(&hook, "pages.example.com", &[]))
            .await
            .unwrap();
        assert_eq!(pages.status(), StatusCode::NOT_FOUND);
        let foreign = app
            .clone()
            .oneshot(post(&hook, "evil.example", &[]))
            .await
            .unwrap();
        assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    }
}
