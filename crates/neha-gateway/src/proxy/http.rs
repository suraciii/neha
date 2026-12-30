//! Upstream requests: replayable bodies, headers, and host handling.

use std::collections::HashSet;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, BodyDataStream, Bytes};
use axum::http::header::{CONNECTION, EXPECT, HOST, TRAILER, TRANSFER_ENCODING, UPGRADE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use http_body::Body as HttpBody;
use http_body::Frame;
use neha::cluster::{GATEWAY_SIGNATURE_HEADER as SIGNATURE_HEADER, OWNER_ADDR_HEADER};
use neha::routing::normalize_domain;
use tokio::time::Instant;
use uuid::Uuid;

use crate::config::{Config, PoolGatewayUrl, forwarded_address, trusted_peer};

/// Marks a request that already crossed one compute-pool boundary.
pub(super) const POOL_FORWARDED_HEADER: &str = "x-neha-pool-forwarded";

/// Which transport failures a root request may replay once.
///
/// Any bodyless idempotent method may replay a connector failure (before bytes
/// leave the Gateway). Only RFC 9110 safe bodyless methods may replay a close
/// before response headers, because the upstream may already have received and
/// applied a mutating `PUT` or `DELETE` before the connection dropped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RootReplay {
    None,
    ConnectOnly,
    ConnectOrClosed,
}

pub(super) fn root_replay_policy(method: &Method, body: &Body) -> RootReplay {
    let size_hint = body.size_hint();
    let bodyless = size_hint.lower() == 0 && size_hint.upper() == Some(0);
    if !bodyless {
        return RootReplay::None;
    }
    match *method {
        Method::GET | Method::HEAD | Method::OPTIONS => RootReplay::ConnectOrClosed,
        Method::PUT | Method::DELETE => RootReplay::ConnectOnly,
        _ => RootReplay::None,
    }
}

pub(super) fn owner_addr_header(headers: &HeaderMap) -> Option<SocketAddr> {
    let mut values = headers.get_all(OWNER_ADDR_HEADER).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    value.parse::<SocketAddr>().ok()
}

pub(super) struct BodyProgress {
    start: Instant,
    last_progress_ms: AtomicU64,
}

impl BodyProgress {
    pub(super) fn new(start: Instant) -> Self {
        Self {
            start,
            last_progress_ms: AtomicU64::new(0),
        }
    }

    pub(super) fn record(&self) {
        let elapsed = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_progress_ms.fetch_max(elapsed, Ordering::Relaxed);
    }

    pub(super) fn deadline(&self, timeout: Duration) -> Instant {
        let elapsed = Duration::from_millis(self.last_progress_ms.load(Ordering::Relaxed));
        self.start + elapsed + timeout
    }
}

pub(super) struct ProgressBody {
    inner: Body,
    progress: Arc<BodyProgress>,
}

impl ProgressBody {
    pub(super) fn new(inner: Body, progress: Arc<BodyProgress>) -> Self {
        Self { inner, progress }
    }
}

impl HttpBody for ProgressBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let poll = Pin::new(&mut self.inner).poll_frame(cx);
        if let Poll::Ready(Some(Ok(ref frame))) = poll
            && frame.data_ref().is_some_and(|data| !data.is_empty())
        {
            self.progress.record();
        }
        poll
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

#[derive(Clone)]
pub(super) struct RequestHead {
    pub(super) method: Method,
    pub(super) uri: Uri,
    pub(super) headers: HeaderMap,
    /// Whether this request crosses a compute-pool boundary to a remote Gateway.
    pub(super) pool_forwarded: bool,
}

/// One upstream authority plus the scheme used to reach it.
#[derive(Clone, Debug)]
pub(super) struct Upstream {
    pub(super) scheme: &'static str,
    pub(super) authority: String,
}

impl Upstream {
    pub(super) fn http(authority: impl ToString) -> Self {
        Self {
            scheme: "http",
            authority: authority.to_string(),
        }
    }

    pub(super) fn from_pool_gateway(url: &PoolGatewayUrl) -> Self {
        Self {
            scheme: if url.scheme == "https" {
                "https"
            } else {
                "http"
            },
            authority: url.authority.clone(),
        }
    }
}

impl std::fmt::Display for Upstream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}://{}", self.scheme, self.authority)
    }
}

pub(super) fn rate_limited() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, HeaderValue::from_static("1"))],
    )
        .into_response()
}

/// The uniform 404 for a `/hooks/v1/` path the Gateway refuses before any
/// Space lookup, in the Space handler's own JSON error shape.
pub(super) fn webhook_not_found() -> Response {
    webhook_json_response(StatusCode::NOT_FOUND, r#"{"error":"not_found"}"#)
}

/// The 429 for a well-formed Webhook delivery that exceeded the per-address
/// budget. The window is stated both as `Retry-After` and in the body, so a
/// client that waits it out never retries into the same window.
pub(super) fn webhook_rate_limited(retry_after_secs: u64) -> Response {
    let mut response = webhook_json_response(
        StatusCode::TOO_MANY_REQUESTS,
        format!(r#"{{"error":"rate_limited","retry_after_seconds":{retry_after_secs}}}"#),
    );
    if let Ok(value) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

/// Builds one Gateway-owned Webhook ingress answer in the Space handler's
/// JSON error shape. It is never cached and never sets a cookie.
fn webhook_json_response(status: StatusCode, body: impl Into<String>) -> Response {
    (
        status,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (
                HeaderName::from_static("x-content-type-options"),
                HeaderValue::from_static("nosniff"),
            ),
        ],
        body.into(),
    )
        .into_response()
}

pub(super) fn state_host(request: &Request<Body>) -> String {
    single_host(request.headers())
        .ok()
        .and_then(|host| authority_host(&host))
        .unwrap_or_default()
}

pub(super) fn single_host(headers: &HeaderMap) -> Result<String, StatusCode> {
    let mut values = headers.get_all(HOST).iter();
    let value = values.next().ok_or(StatusCode::BAD_REQUEST)?;
    if values.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let value = value.to_str().map_err(|_| StatusCode::BAD_REQUEST)?;
    if value.is_empty() || value.contains(char::is_whitespace) || value.contains('/') {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(value.to_owned())
}

pub(super) fn authority_host(host: &str) -> Option<String> {
    let authority = host.parse::<axum::http::uri::Authority>().ok()?;
    Some(normalize_domain(authority.host()))
}

pub(super) fn raw_target(uri: &Uri) -> String {
    uri.path_and_query()
        .map_or_else(|| uri.path().to_owned(), |value| value.as_str().to_owned())
}

/// Extracts the optional exact `?target_pod=<uuid>` selector from an internal
/// control request.
pub(super) fn target_pod_query(uri: &Uri) -> Result<Option<Uuid>, StatusCode> {
    let Some(query) = uri.query() else {
        return Ok(None);
    };
    let mut target = None;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key != "target_pod" {
            continue;
        }
        if target.is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        target = Some(value.parse::<Uuid>().map_err(|_| StatusCode::BAD_REQUEST)?);
    }
    Ok(target)
}

pub(super) fn forwarded(
    config: &Config,
    peer: SocketAddr,
    headers: &HeaderMap,
) -> (std::net::IpAddr, &'static str) {
    if !trusted_peer(config, peer.ip()) {
        return (crate::config::canonical(peer.ip()), "http");
    }
    let ip = headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|value| value.to_str().ok())
        .and_then(forwarded_address)
        .filter(|ip| !ip.is_loopback() && !trusted_peer(config, *ip))
        .unwrap_or_else(|| crate::config::canonical(peer.ip()));
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| match value {
            "https" => Some("https"),
            "http" => Some("http"),
            _ => None,
        })
        .unwrap_or("http");
    (ip, proto)
}

pub(super) fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    connection_tokens(headers).contains("upgrade")
        && headers
            .get(UPGRADE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

fn connection_tokens(headers: &HeaderMap) -> HashSet<String> {
    headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .collect()
}

pub(super) fn end_to_end_headers(headers: &HeaderMap) -> HeaderMap {
    let mut removed: HashSet<HeaderName> = connection_tokens(headers)
        .into_iter()
        .filter_map(|value| HeaderName::from_bytes(value.as_bytes()).ok())
        .collect();
    for name in [
        CONNECTION,
        HeaderName::from_static("proxy-connection"),
        HeaderName::from_static("keep-alive"),
        HeaderName::from_static("proxy-authenticate"),
        HeaderName::from_static("proxy-authorization"),
        TE_HEADER,
        TRAILER,
        TRANSFER_ENCODING,
        UPGRADE,
        HOST,
        HeaderName::from_static(SIGNATURE_HEADER),
        HeaderName::from_static(OWNER_ADDR_HEADER),
        HeaderName::from_static("x-forwarded-for"),
        HeaderName::from_static("x-forwarded-proto"),
        HeaderName::from_static(POOL_FORWARDED_HEADER),
    ] {
        removed.insert(name);
    }
    let mut output = HeaderMap::new();
    for (name, value) in headers {
        if !removed.contains(name) {
            output.append(name.clone(), value.clone());
        }
    }
    output
}

const TE_HEADER: HeaderName = HeaderName::from_static("te");

pub(super) enum Replay {
    Empty,
    Continue(Arc<SharedBody>),
    Never,
}

impl Replay {
    pub(super) fn new(headers: &HeaderMap, body: &mut Body) -> Self {
        if body.size_hint().lower() == 0 && body.size_hint().upper() == Some(0) {
            return Self::Empty;
        }
        if is_websocket_upgrade(headers) {
            return Self::Never;
        }
        if headers
            .get(EXPECT)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.eq_ignore_ascii_case("100-continue"))
        {
            let size_hint = body.size_hint();
            return Self::Continue(Arc::new(SharedBody {
                stream: Mutex::new(Some(std::mem::take(body).into_data_stream())),
                started: AtomicBool::new(false),
                size_hint,
                gate: Arc::new(ContinueGate {
                    allowed: AtomicBool::new(false),
                    upstream_continued: AtomicBool::new(false),
                    notify: Arc::new(tokio::sync::Notify::new()),
                }),
            }));
        }
        Self::Never
    }
}

/// Rebuilds a request after a connector failure, before any request bytes exist.
///
/// `Continue` re-checks `started`: a connector error must leave it false. The
/// gate and abandoned handling match the existing 421 retry contract; streamed
/// bodies are never replayed.
pub(super) fn connection_retry_body(
    replay: &Replay,
    head: &mut RequestHead,
    first_abandoned: &Arc<AtomicBool>,
) -> Option<Body> {
    match replay {
        Replay::Empty => Some(Body::empty()),
        Replay::Continue(shared) if !shared.started.load(Ordering::SeqCst) => {
            first_abandoned.store(true, Ordering::SeqCst);
            shared.gate.allowed.store(true, Ordering::SeqCst);
            head.headers.remove(EXPECT);
            Some(Body::new(ReplayBody::new(
                Arc::clone(shared),
                Arc::new(AtomicBool::new(false)),
            )))
        }
        Replay::Continue(_) | Replay::Never => None,
    }
}

pub(super) struct SharedBody {
    stream: Mutex<Option<BodyDataStream>>,
    pub(super) started: AtomicBool,
    size_hint: http_body::SizeHint,
    pub(super) gate: Arc<ContinueGate>,
}

pub(super) struct ContinueGate {
    pub(super) allowed: AtomicBool,
    pub(super) upstream_continued: AtomicBool,
    pub(super) notify: Arc<tokio::sync::Notify>,
}

impl SharedBody {
    pub(super) fn can_retry_after_421(&self) -> bool {
        !self.started.load(Ordering::SeqCst) && !self.gate.upstream_continued.load(Ordering::SeqCst)
    }
}

pub(super) struct ReplayBody {
    shared: Arc<SharedBody>,
    notified: Option<Pin<Box<tokio::sync::futures::OwnedNotified>>>,
    abandoned: Arc<AtomicBool>,
}

impl ReplayBody {
    pub(super) fn new(shared: Arc<SharedBody>, abandoned: Arc<AtomicBool>) -> Self {
        Self {
            shared,
            notified: None,
            abandoned,
        }
    }
}

impl HttpBody for ReplayBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if this.abandoned.load(Ordering::SeqCst) {
            return Poll::Ready(None);
        }
        loop {
            if this.shared.gate.allowed.load(Ordering::SeqCst) {
                break;
            }
            let polled = {
                let notified = this.notified.get_or_insert_with(|| {
                    Box::pin(Arc::clone(&this.shared.gate.notify).notified_owned())
                });
                notified.as_mut().enable();
                if this.shared.gate.allowed.load(Ordering::SeqCst) {
                    Poll::Ready(())
                } else {
                    notified.as_mut().poll(cx)
                }
            };
            if polled.is_pending() {
                return Poll::Pending;
            }
            this.notified = None;
        }
        this.shared.started.store(true, Ordering::SeqCst);
        let mut stream = this.shared.stream.lock().expect("replayable request body");
        let stream = stream
            .as_mut()
            .expect("a replayable body is polled only once per attempt");
        Pin::new(stream).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        if self.abandoned.load(Ordering::SeqCst) {
            return true;
        }
        self.shared
            .stream
            .lock()
            .expect("replayable request body")
            .as_ref()
            .is_none_or(|stream| stream.is_end_stream())
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.shared.size_hint
    }
}
