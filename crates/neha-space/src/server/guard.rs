//! HTTP request guards: route naming, tracing, Host/Origin checks, and
//! security headers.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Request, State};
use axum::http::header::{CACHE_CONTROL, HOST, ORIGIN};
use axum::http::{HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::origin::OriginKind;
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
    let is_safe_method = matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    );
    let origin = request
        .headers()
        .get(ORIGIN)
        .and_then(|value| value.to_str().ok());
    let bearer = match neha_net::credentials::request_credential(request.headers()) {
        Ok(credential) => credential.is_some(),
        Err(_) => {
            return ApiError::new(
                axum::http::StatusCode::UNAUTHORIZED,
                neha::error::ErrorCode::Unauthorized,
                "the Authorization header is not valid",
            )
            .into_response();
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
                return ApiError::forbidden("a browser Origin must name this Space")
                    .into_response();
            }
        } else if (!same_site || !resolved.is_browser()) && !bearer {
            tracing::warn!(target: "neha::security", event = "security.reject", reason = "origin", "a browser Origin did not name this Space");
            return ApiError::forbidden("a browser Origin must name this Space").into_response();
        }
    }

    let mut response = next.run(request).await;
    add_space_security_headers(
        &mut response,
        Some(resolved.origin.as_str()),
        resolved.emit_hsts,
        host,
    );
    if path == "/healthz" || path == "/api" || path.starts_with("/api/") {
        let headers = response.headers_mut();
        if !headers.contains_key("cache-control") {
            headers.insert("cache-control", HeaderValue::from_static("no-store"));
        }
    }
    response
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
